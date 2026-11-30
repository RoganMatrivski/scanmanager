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

/**
 * Generates a per-machine token. Format: `<node id>.<random>`, so the node can
 * be looked up without scanning. Only the SHA-256 of the token is stored.
 */
export async function generateNodeToken(id: string) {
	const bytes = crypto.getRandomValues(new Uint8Array(32));
	const secret = btoa(String.fromCharCode(...bytes))
		.replaceAll("+", "-")
		.replaceAll("/", "_")
		.replace(/=+$/, "");
	const token = `${id}.${secret}`;
	return { token, hash: await sha256Hex(token) };
}

/**
 * Node endpoints: identifies the calling machine and checks it is registered.
 *
 * - Token: `Authorization: Bearer <node id>.<secret>`.
 */
export async function authenticateNode(c: AppContext): Promise<NodeRecord> {
	const store = getStore(c);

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
