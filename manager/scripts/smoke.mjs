// End-to-end check of the manager API against a running `npm run dev`.
//
//   node scripts/smoke.mjs [base url]      (default http://127.0.0.1:8787)
//
// Start the manager with `npx wrangler dev --var SMOKE_SECRET:smoke-value`
// so the secret-reference check has a secret to read.
//
// Reads ADMIN_TOKEN from the environment or from .dev.vars. Creates machines
// and settings whose names start with "smoke-" and removes them at the end.
// Do not point it at production.

import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

const BASE = process.argv[2] ?? "http://127.0.0.1:8787";

const adminToken =
	process.env.ADMIN_TOKEN ??
	readFileSync(new URL("../.dev.vars", import.meta.url), "utf8")
		.match(/^ADMIN_TOKEN\s*=\s*"?([^"\r\n]*)"?/m)?.[1];
assert.ok(adminToken, "ADMIN_TOKEN not set and not found in .dev.vars");

const call = async (method, path, { headers = {}, body } = {}) => {
	const res = await fetch(BASE + path, {
		method,
		headers: {
			...(body !== undefined && { "content-type": "application/json" }),
			...headers,
		},
		body: body === undefined ? undefined : JSON.stringify(body),
	});
	const text = await res.text();
	let json;
	try {
		json = JSON.parse(text);
	} catch {
		json = text;
	}
	return { status: res.status, json };
};

const admin = { Authorization: `Bearer ${adminToken}` };

// A machine with an ed25519 key, like an iroh endpoint.
const { publicKey, privateKey } = generateKeyPairSync("ed25519");
const signerId = publicKey
	.export({ format: "der", type: "spki" })
	.subarray(-32)
	.toString("hex");

const signedHeaders = (method, path, body = "", ts = Math.floor(Date.now() / 1000)) => {
	const bodyHash = createHash("sha256").update(body).digest("hex");
	const msg = `scanmanager-v1\n${method}\n${path}\n${ts}\n${bodyHash}`;
	return {
		"X-Node-Id": signerId,
		"X-Timestamp": String(ts),
		"X-Signature": sign(null, Buffer.from(msg), privateKey).toString("hex"),
	};
};

const tokenId = "smoke-token-node";
let failures = 0;
const check = async (name, fn) => {
	try {
		await fn();
		console.log(`ok   ${name}`);
	} catch (e) {
		failures++;
		console.log(`FAIL ${name}\n     ${e.message.replaceAll("\n", "\n     ")}`);
	}
};

await check("admin endpoints reject missing token", async () => {
	assert.equal((await call("GET", "/nodes")).status, 401);
	assert.equal(
		(await call("PUT", "/config/global/smoke-x", { body: { value: "1" } })).status,
		401,
	);
});

await check("register machines", async () => {
	let r = await call("PUT", `/nodes/${signerId}`, {
		headers: admin,
		body: { role: "worker", name: "smoke signer" },
	});
	assert.equal(r.status, 200, JSON.stringify(r.json));
	r = await call("PUT", `/nodes/${tokenId}`, {
		headers: admin,
		body: { role: "client" },
	});
	assert.equal(r.status, 200, JSON.stringify(r.json));
	r = await call("PUT", "/nodes/worker", { headers: admin, body: { role: "worker" } });
	assert.equal(r.status, 400, "reserved scope name accepted as machine ID");
});

await check("store settings", async () => {
	const put = (scope, key, value) =>
		call("PUT", `/config/${scope}/${key}`, { headers: admin, body: { value } });
	for (const [scope, key, value] of [
		["global", "smoke-shared", "global"],
		["global", "smoke-override", "global"],
		["worker", "smoke-override", "worker"],
		["worker", "smoke-role", "worker"],
		[signerId, "smoke-role", "machine"],
		["client", "smoke-client-only", "client"],
	]) {
		const r = await put(scope, key, value);
		assert.equal(r.status, 200, JSON.stringify(r.json));
	}
});

await check("signed GET /config merges global < role < machine", async () => {
	const r = await call("GET", "/config", { headers: signedHeaders("GET", "/config") });
	assert.equal(r.status, 200, JSON.stringify(r.json));
	assert.equal(r.json.node.id, signerId);
	assert.equal(r.json.node.role, "worker");
	assert.equal(r.json.config["smoke-shared"], "global");
	assert.equal(r.json.config["smoke-override"], "worker");
	assert.equal(r.json.config["smoke-role"], "machine");
	assert.equal(r.json.config["smoke-client-only"], undefined);
});

await check("bad signatures are rejected", async () => {
	const h = signedHeaders("GET", "/config");
	const flipped = (h["X-Signature"][0] === "0" ? "1" : "0") + h["X-Signature"].slice(1);
	assert.equal(
		(await call("GET", "/config", { headers: { ...h, "X-Signature": flipped } })).status,
		401,
	);
	// signed for a different path
	assert.equal(
		(await call("GET", "/config", { headers: signedHeaders("GET", "/nodes") })).status,
		401,
	);
	// too old
	const old = signedHeaders("GET", "/config", "", Math.floor(Date.now() / 1000) - 3600);
	assert.equal((await call("GET", "/config", { headers: old })).status, 401);
});

await check("unregistered signer is rejected", async () => {
	const other = generateKeyPairSync("ed25519");
	const id = other.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex");
	const ts = Math.floor(Date.now() / 1000);
	const msg = `scanmanager-v1\nGET\n/config\n${ts}\n${createHash("sha256").update("").digest("hex")}`;
	const r = await call("GET", "/config", {
		headers: {
			"X-Node-Id": id,
			"X-Timestamp": String(ts),
			"X-Signature": sign(null, Buffer.from(msg), other.privateKey).toString("hex"),
		},
	});
	assert.equal(r.status, 401);
});

await check("settings can point at Cloudflare secrets", async () => {
	const put = (key, body) =>
		call("PUT", `/config/${signerId}/${key}`, { headers: admin, body });
	assert.equal((await put("smoke-a", { secret: "ADMIN_TOKEN" })).status, 400);
	assert.equal((await put("smoke-a", { value: "x", secret: "SMOKE_SECRET" })).status, 400);
	assert.equal((await put("smoke-a", {})).status, 400);

	let r = await put("smoke-secret", { secret: "SMOKE_SECRET" });
	assert.equal(r.status, 200, JSON.stringify(r.json));
	assert.equal(r.json.value, null);
	assert.equal(r.json.secret, "SMOKE_SECRET");
	// an unset secret on the machine scope hides the role-scope value
	r = await put("smoke-override", { secret: "SMOKE_UNSET" });
	assert.equal(r.status, 200, JSON.stringify(r.json));

	const me = await call("GET", "/config", { headers: signedHeaders("GET", "/config") });
	assert.equal(me.status, 200, JSON.stringify(me.json));
	assert.equal(me.json.config["smoke-secret"], "smoke-value", "start wrangler dev with --var SMOKE_SECRET:smoke-value");
	assert.equal(me.json.config["smoke-override"], undefined);
	assert.deepEqual(me.json.missing, ["smoke-override"]);
});

await check("token fallback", async () => {
	const r = await call("POST", `/nodes/${tokenId}/token`, { headers: admin });
	assert.equal(r.status, 200, JSON.stringify(r.json));
	const token = r.json.token;
	assert.ok(token.startsWith(`${tokenId}.`));

	const me = await call("GET", "/config", { headers: { Authorization: `Bearer ${token}` } });
	assert.equal(me.status, 200, JSON.stringify(me.json));
	assert.equal(me.json.node.role, "client");
	assert.equal(me.json.config["smoke-client-only"], "client");
	assert.equal(me.json.config["smoke-role"], undefined);

	const bad = await call("GET", "/config", { headers: { Authorization: `Bearer ${token}x` } });
	assert.equal(bad.status, 401);

	await call("DELETE", `/nodes/${tokenId}/token`, { headers: admin });
	const revoked = await call("GET", "/config", { headers: { Authorization: `Bearer ${token}` } });
	assert.equal(revoked.status, 401);
});

await check("cleanup", async () => {
	for (const [scope, key] of [
		["global", "smoke-shared"],
		["global", "smoke-override"],
		["worker", "smoke-override"],
		["worker", "smoke-role"],
		["client", "smoke-client-only"],
	]) {
		const r = await call("DELETE", `/config/${scope}/${key}`, { headers: admin });
		assert.equal(r.status, 200, `${scope}/${key}: ${JSON.stringify(r.json)}`);
	}
	for (const id of [signerId, tokenId]) {
		const r = await call("DELETE", `/nodes/${id}`, { headers: admin });
		assert.equal(r.status, 200, JSON.stringify(r.json));
	}
	// machine-scoped settings go with the machine
	const left = await call("GET", `/config/${signerId}`, { headers: admin });
	assert.deepEqual(left.json, []);
});

console.log(failures ? `\n${failures} check(s) failed` : "\nall checks passed");
process.exitCode = failures ? 1 : 0;
