import type { Context } from "hono";
import { HTTPException } from "hono/http-exception";
import type { ConfigStore, NodeRecord } from "./store";

export type Env = Cloudflare.Env & { ADMIN_TOKEN?: string };
export type AppContext = Context<{ Bindings: Env }>;

export const getStore = (c: AppContext) =>
	c.env.CONFIG_STORE.get(
		c.env.CONFIG_STORE.idFromName("global"),
	) as unknown as DurableObjectStub<ConfigStore>;

const encoder = new TextEncoder();

export const toHex = (buf: ArrayBuffer | Uint8Array) =>
	Array.from(buf instanceof Uint8Array ? buf : new Uint8Array(buf), (b) =>
		b.toString(16).padStart(2, "0"),
	).join("");

export const sha256Hex = async (data: string | Uint8Array) =>
	toHex(
		await crypto.subtle.digest(
			"SHA-256",
			typeof data === "string" ? encoder.encode(data) : data,
		),
	);

/** Constant-time string comparison (both sides are hashed first so lengths match). */
const safeEqual = async (a: string, b: string) => {
	const [ha, hb] = await Promise.all([
		crypto.subtle.digest("SHA-256", encoder.encode(a)),
		crypto.subtle.digest("SHA-256", encoder.encode(b)),
	]);
	return crypto.subtle.timingSafeEqual(ha, hb);
};

const unauthorized = (message: string) =>
	new HTTPException(401, { message });

const bearer = (c: AppContext) => {
	const header = c.req.header("Authorization");
	const match = header?.match(/^Bearer\s+(.+)$/i);
	return match ? match[1].trim() : null;
};

/** Admin endpoints: `Authorization: Bearer <ADMIN_TOKEN>`. */
export async function requireAdmin(c: AppContext): Promise<void> {
	const expected = c.env.ADMIN_TOKEN;
	if (!expected) {
		throw new HTTPException(503, {
			message: "ADMIN_TOKEN is not configured on the manager",
		});
	}
	const got = bearer(c);
	if (!got || !(await safeEqual(got, expected))) {
		throw unauthorized("admin token required");
	}
}

/** `bytes` random bytes, base64url without padding. */
export const randomToken = (bytes: number) =>
	btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(bytes))))
		.replaceAll("+", "-")
		.replaceAll("/", "_")
		.replace(/=+$/, "");

/**
 * Generates a per-machine token. Format: `<node id>.<random>`, so the node can
 * be looked up without scanning. Only the SHA-256 of the token is stored.
 */
export async function generateNodeToken(id: string) {
	const token = `${id}.${randomToken(32)}`;
	return { token, hash: await sha256Hex(token) };
}

/** How far a signed request's timestamp may be from the manager's clock. */
export const SIGNATURE_WINDOW_SECS = 300;

const fromHex = (hex: string) =>
	new Uint8Array(hex.match(/../g)?.map((b) => Number.parseInt(b, 16)) ?? []);

/**
 * The bytes a machine signs (UTF-8), one field per line:
 *
 * ```text
 * scanmanager-v1
 * <METHOD>
 * <path and query, e.g. /config>
 * <X-Timestamp>
 * <hex SHA-256 of the request body (of empty input when there is none)>
 * ```
 */
export const signingString = (
	method: string,
	pathAndQuery: string,
	timestamp: string,
	bodySha256Hex: string,
) =>
	`scanmanager-v1\n${method.toUpperCase()}\n${pathAndQuery}\n${timestamp}\n${bodySha256Hex}`;

async function verifySignedRequest(c: AppContext, id: string): Promise<void> {
	const timestamp = c.req.header("X-Timestamp") ?? "";
	const signature = c.req.header("X-Signature") ?? "";

	if (!/^[0-9a-f]{64}$/.test(id)) {
		throw unauthorized("X-Node-Id must be a hex ed25519 public key");
	}
	if (!/^[0-9a-f]{128}$/.test(signature)) {
		throw unauthorized("X-Signature must be a hex ed25519 signature");
	}
	if (
		!/^\d{1,12}$/.test(timestamp) ||
		Math.abs(Date.now() / 1000 - Number(timestamp)) > SIGNATURE_WINDOW_SECS
	) {
		throw unauthorized(
			`X-Timestamp must be unix seconds within ${SIGNATURE_WINDOW_SECS}s of now`,
		);
	}

	const body = new Uint8Array(await c.req.raw.clone().arrayBuffer());
	const url = new URL(c.req.url);
	const message = signingString(
		c.req.method,
		url.pathname + url.search,
		timestamp,
		await sha256Hex(body),
	);

	const key = await crypto.subtle.importKey(
		"raw",
		fromHex(id),
		{ name: "Ed25519" },
		false,
		["verify"],
	);
	const ok = await crypto.subtle.verify(
		{ name: "Ed25519" },
		key,
		fromHex(signature),
		encoder.encode(message),
	);
	if (!ok) throw unauthorized("bad signature");
}

/**
 * Node endpoints: identifies the calling machine and checks it is registered.
 *
 * - Signed (preferred): `X-Node-Id` (hex iroh public key, which is also the
 *   machine ID), `X-Timestamp` (unix seconds) and `X-Signature` (hex ed25519
 *   signature over {@link signingString}).
 * - Token (fallback): `Authorization: Bearer <node id>.<secret>`.
 */
export async function authenticateNode(c: AppContext): Promise<NodeRecord> {
	const store = getStore(c);

	const signedId = c.req.header("X-Node-Id");
	if (signedId !== undefined) {
		await verifySignedRequest(c, signedId);
		const node = await store.getNode(signedId);
		if (!node) throw unauthorized("machine is not registered");
		await store.touchNode(node.id);
		return node;
	}

	const token = bearer(c);
	if (!token) throw unauthorized("node credentials required");

	const id = token.slice(0, token.indexOf("."));
	const node = id ? await store.getNode(id) : null;
	if (
		!node?.tokenHash ||
		!(await safeEqual(await sha256Hex(token), node.tokenHash))
	) {
		throw unauthorized("invalid node token");
	}

	await store.touchNode(node.id);
	return node;
}
