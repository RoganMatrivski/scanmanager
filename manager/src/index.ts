import { fromHono } from "chanfana";
import { Hono } from "hono";
import { HTTPException } from "hono/http-exception";
import type { Env } from "./auth";
import {
	DeleteConfig,
	GetMyConfig,
	ListScopeConfig,
	PutConfig,
} from "./routes/config";
import { CreateLink, DeleteLink, ListLinks, serveLink } from "./routes/links";
import {
	DeleteNode,
	IssueNodeToken,
	ListNodes,
	PutNode,
	RevokeNodeToken,
} from "./routes/nodes";

export { ConfigStore } from "./store";

const app = new Hono<{ Bindings: Env }>();

app.onError((err, c) => {
	if (err instanceof HTTPException) {
		// chanfana validation errors carry their own response
		if (err.res) return err.getResponse();
		return c.json({ error: err.message }, err.status);
	}
	console.error(err);
	return c.json({ error: "internal error" }, 500);
});

const openapi = fromHono(app, {
	docs_url: "/docs",
	openapi_url: "/openapi.json",
	// progenitor (the Rust client in core) only reads OpenAPI 3.0
	openapiVersion: "3",
	schema: {
		info: {
			title: "ScanManager Manager API",
			version: "2.0.0",
			description:
				"Settings server for ScanManager. Machines (workers and clients) are given only this URL and fetch the rest of their settings from `GET /config`.",
		},
	},
});

openapi.registry.registerComponent("securitySchemes", "adminToken", {
	type: "http",
	scheme: "bearer",
	description: "`ADMIN_TOKEN` secret of the manager",
});
openapi.registry.registerComponent("securitySchemes", "nodeToken", {
	type: "http",
	scheme: "bearer",
	description: "Per-machine token `<node id>.<secret>` from `POST /nodes/{id}/token`",
});
openapi.registry.registerComponent("securitySchemes", "nodeSignature", {
	type: "apiKey",
	in: "header",
	name: "X-Signature",
	description:
		"Ed25519 signature by the machine's iroh key, sent with `X-Node-Id` (hex public key) and `X-Timestamp` (unix seconds). Signed bytes: `scanmanager-v1\\n<METHOD>\\n<path+query>\\n<timestamp>\\n<hex sha256(body)>`.",
});

// Machines
openapi.get("/config", GetMyConfig);
openapi.post("/links", CreateLink);

// Public: the token is the credential. Not in the spec, it serves files.
app.get("/f/:token", serveLink);

// Admin
openapi.get("/config/:scope", ListScopeConfig);
openapi.put("/config/:scope/:key", PutConfig);
openapi.delete("/config/:scope/:key", DeleteConfig);

openapi.get("/nodes", ListNodes);
openapi.put("/nodes/:id", PutNode);
openapi.delete("/nodes/:id", DeleteNode);
openapi.post("/nodes/:id/token", IssueNodeToken);
openapi.delete("/nodes/:id/token", RevokeNodeToken);

openapi.get("/links", ListLinks);
openapi.delete("/links/:token", DeleteLink);

export default app;
