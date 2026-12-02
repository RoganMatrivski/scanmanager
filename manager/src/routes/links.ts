import { AwsClient } from "aws4fetch";
import { contentJson, OpenAPIRoute } from "chanfana";
import { HTTPException } from "hono/http-exception";
import { z } from "zod";
import {
	type AppContext,
	authenticateNode,
	getStore,
	randomToken,
	requireAdmin,
} from "../auth";
import { ErrorSchema, LinkSchema, LinkToken, OkSchema } from "../schemas";
import { resolveSettings } from "../settings";
import type { LinkRecord } from "../store";

const admin = [{ adminToken: [] }];
const node: Record<string, string[]>[] = [
	{ nodeSignature: [] },
	{ nodeToken: [] },
];

/** 24 random bytes: 32 base64url characters. */
const TOKEN_BYTES = 24;

const unauthorized = {
	description: "Missing or invalid credentials",
	...contentJson(ErrorSchema),
};

const publicLink = (
	c: AppContext,
	l: LinkRecord,
): z.infer<typeof LinkSchema> => ({
	token: l.token,
	url: `${new URL(c.req.url).origin}/f/${l.token}`,
	key: l.key,
	name: l.name,
	createdBy: l.createdBy,
	createdAt: l.createdAt,
});

export class CreateLink extends OpenAPIRoute {
	schema = {
		operationId: "create_link",
		tags: ["node"],
		summary: "Get a public link to an archive copy",
		description:
			"Workers only. Returns a permanent link (`GET /f/<token>`) that serves the object `key` from the archive storage (`ARCHIVE_STORAGE_URI` in the `worker` settings). A key has one link: asking again returns the same one.",
		security: node,
		request: {
			body: contentJson(
				z.object({
					key: z
						.string()
						.min(1)
						.max(1024)
						.refine((k) => !k.startsWith("/") && !k.split("/").includes(".."), {
							message: "key must be relative, without `..`",
						})
						.openapi({
							description: "Object key, relative to the archive storage",
						}),
					name: z
						.string()
						.min(1)
						.max(255)
						.openapi({ description: "File name the link serves it as" }),
				}),
			),
		},
		responses: {
			200: { description: "The link", ...contentJson(LinkSchema) },
			401: unauthorized,
			403: { description: "Not a worker", ...contentJson(ErrorSchema) },
		},
	};

	async handle(c: AppContext) {
		const me = await authenticateNode(c);
		if (me.role !== "worker") {
			throw new HTTPException(403, {
				message: "only workers can create links",
			});
		}
		const { body } = await this.getValidatedData<typeof this.schema>();
		const link = await getStore(c).putLink(
			randomToken(TOKEN_BYTES),
			body.key,
			body.name,
			me.id,
		);
		return c.json(publicLink(c, link));
	}
}

export class ListLinks extends OpenAPIRoute {
	schema = {
		operationId: "list_links",
		tags: ["admin"],
		summary: "List public links, newest first",
		security: admin,
		responses: {
			200: { description: "Links", ...contentJson(z.array(LinkSchema)) },
			401: unauthorized,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const links = await getStore(c).listLinks();
		return c.json(links.map((l) => publicLink(c, l)));
	}
}

export class DeleteLink extends OpenAPIRoute {
	schema = {
		operationId: "delete_link",
		tags: ["admin"],
		summary: "Revoke a public link",
		description: "The file stays in storage; only the link stops working.",
		security: admin,
		request: { params: z.object({ token: LinkToken }) },
		responses: {
			200: { description: "Revoked", ...contentJson(OkSchema) },
			401: unauthorized,
			404: { description: "No such link", ...contentJson(ErrorSchema) },
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params } = await this.getValidatedData<typeof this.schema>();
		if (!(await getStore(c).deleteLink(params.token))) {
			throw new HTTPException(404, { message: "no such link" });
		}
		return c.json({ ok: true });
	}
}

/** Where an archive object lives, from the workers' archive settings. */
interface ArchiveTarget {
	client: AwsClient;
	url: string;
}

/**
 * Reads `ARCHIVE_STORAGE_URI` (`s3://<bucket>/<root>?endpoint=…&region=…`)
 * and `ARCHIVE_STORAGE_OPT_*` from the `worker` settings, the same ones the
 * workers write with (see `worker/src/storage.rs`), and resolves `key` to a
 * path-style S3 URL.
 */
export function archiveTarget(
	settings: Record<string, string>,
	key: string,
): ArchiveTarget {
	const raw = settings.ARCHIVE_STORAGE_URI;
	if (!raw) {
		throw new HTTPException(501, {
			message: "ARCHIVE_STORAGE_URI is not set in the worker settings",
		});
	}
	const uri = new URL(raw);
	if (uri.protocol !== "s3:") {
		throw new HTTPException(501, {
			message: `links only work with s3:// archive storage, not ${uri.protocol}//`,
		});
	}

	// options from the query, overridden by ARCHIVE_STORAGE_OPT_<NAME>
	const opts = new Map<string, string>(uri.searchParams);
	const prefix = "ARCHIVE_STORAGE_OPT_";
	for (const [k, v] of Object.entries(settings)) {
		if (k.startsWith(prefix) && k.length > prefix.length) {
			opts.set(k.slice(prefix.length).toLowerCase(), v);
		}
	}

	const accessKeyId = opts.get("access_key_id");
	const secretAccessKey = opts.get("secret_access_key");
	if (!accessKeyId || !secretAccessKey) {
		throw new HTTPException(501, {
			message: "archive storage credentials are not set in the worker settings",
		});
	}
	const region = opts.get("region") ?? "us-east-1";
	const endpoint = (
		opts.get("endpoint") ?? `https://s3.${region}.amazonaws.com`
	).replace(/\/+$/, "");
	const root = opts.get("root") ?? decodeURIComponent(uri.pathname);

	const path = [uri.hostname, ...root.split("/"), ...key.split("/")]
		.filter((s) => s !== "")
		.map(encodeURIComponent)
		.join("/");
	return {
		client: new AwsClient({
			accessKeyId,
			secretAccessKey,
			service: "s3",
			region,
		}),
		url: `${endpoint}/${path}`,
	};
}

/** `inline` with an ASCII fallback name and the real one (RFC 6266). */
const contentDisposition = (name: string) => {
	const ascii = name.replace(/[^\x20-\x7e]/g, "_").replace(/["\\]/g, "_");
	return `inline; filename="${ascii}"; filename*=UTF-8''${encodeURIComponent(name)}`;
};

/**
 * Types of the files workers archive, for objects stored without a useful
 * Content-Type (the worker doesn't set one, and S3 then has
 * `application/octet-stream`, which browsers only download).
 */
const TYPES: Record<string, string> = {
	avif: "image/avif",
	tif: "image/tiff",
	tiff: "image/tiff",
	jpg: "image/jpeg",
	jpeg: "image/jpeg",
	png: "image/png",
	webp: "image/webp",
	pdf: "application/pdf",
};

const contentType = (stored: string | null, name: string) => {
	if (
		stored &&
		stored !== "application/octet-stream" &&
		stored !== "binary/octet-stream"
	) {
		return stored;
	}
	const ext = name.slice(name.lastIndexOf(".") + 1).toLowerCase();
	return TYPES[ext] ?? stored ?? "application/octet-stream";
};

const PASSED_HEADERS = [
	"content-length",
	"content-range",
	"accept-ranges",
	"etag",
	"last-modified",
];

/**
 * `GET /f/:token`: public, the token is the only credential. Streams the
 * archive copy from storage; `Range` requests are passed through.
 *
 * Plain Hono route, not in the OpenAPI spec: it's for browsers and returns
 * the file itself.
 */
export async function serveLink(c: AppContext) {
	const token = c.req.param("token") ?? "";
	const link = LinkToken.safeParse(token).success
		? await getStore(c).getLink(token)
		: null;
	if (!link) throw new HTTPException(404, { message: "no such link" });

	const entries = await getStore(c).configForRole("worker");
	const { values } = resolveSettings(entries, c.env);
	const target = archiveTarget(values, link.key);

	const headers: Record<string, string> = {};
	const range = c.req.header("Range");
	if (range) headers.Range = range;
	const upstream = await target.client.fetch(target.url, { headers });

	if (upstream.status === 404) {
		throw new HTTPException(404, {
			message: "the file is no longer in storage",
		});
	}
	if (upstream.status === 416) {
		return new Response(null, {
			status: 416,
			headers: { "content-range": upstream.headers.get("content-range") ?? "" },
		});
	}
	if (upstream.status !== 200 && upstream.status !== 206) {
		console.error(
			`archive fetch for ${link.key}: ${upstream.status} ${await upstream.text()}`,
		);
		throw new HTTPException(502, { message: "storage refused the request" });
	}

	const out = new Headers();
	for (const h of PASSED_HEADERS) {
		const v = upstream.headers.get(h);
		if (v) out.set(h, v);
	}
	out.set(
		"content-type",
		contentType(upstream.headers.get("content-type"), link.name),
	);
	out.set("content-disposition", contentDisposition(link.name));
	// an archive key is never overwritten (see worker/src/workflows/prepare.rs)
	out.set("cache-control", "private, max-age=86400, immutable");
	out.set("x-robots-tag", "noindex");
	out.set("x-content-type-options", "nosniff");
	return new Response(upstream.body, { status: upstream.status, headers: out });
}
