import { contentJson, OpenAPIRoute } from "chanfana";
import { HTTPException } from "hono/http-exception";
import { z } from "zod";
import {
	type AppContext,
	generateNodeToken,
	getStore,
	requireAdmin,
} from "../auth";
import {
	ErrorSchema,
	NodeId,
	NodeSchema,
	OkSchema,
	RoleSchema,
} from "../schemas";
import type { NodeRecord } from "../store";

const admin = [{ adminToken: [] }];

const publicNode = (n: NodeRecord): z.infer<typeof NodeSchema> => ({
	id: n.id,
	role: n.role,
	name: n.name,
	hasToken: n.tokenHash !== null,
	createdAt: n.createdAt,
	lastSeen: n.lastSeen,
});

const unauthorized = { description: "Not an admin", ...contentJson(ErrorSchema) };
const notFound = { description: "No such machine", ...contentJson(ErrorSchema) };

export class ListNodes extends OpenAPIRoute {
	schema = {
		operationId: "list_nodes",
		tags: ["admin"],
		summary: "List registered machines",
		security: admin,
		responses: {
			200: {
				description: "Registered machines",
				...contentJson(z.array(NodeSchema)),
			},
			401: unauthorized,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const nodes = await getStore(c).listNodes();
		return c.json(nodes.map(publicNode));
	}
}

export class PutNode extends OpenAPIRoute {
	schema = {
		operationId: "put_node",
		tags: ["admin"],
		summary: "Register a machine or change its role/name",
		security: admin,
		request: {
			params: z.object({ id: NodeId }),
			body: contentJson(
				z.object({
					role: RoleSchema,
					name: z.string().max(128).nullish(),
				}),
			),
		},
		responses: {
			200: { description: "The machine", ...contentJson(NodeSchema) },
			401: unauthorized,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params, body } = await this.getValidatedData<typeof this.schema>();
		const node = await getStore(c).putNode(
			params.id,
			body.role,
			body.name ?? null,
		);
		return c.json(publicNode(node));
	}
}

export class DeleteNode extends OpenAPIRoute {
	schema = {
		operationId: "delete_node",
		tags: ["admin"],
		summary: "Remove a machine and every setting scoped to it",
		security: admin,
		request: { params: z.object({ id: NodeId }) },
		responses: {
			200: { description: "Removed", ...contentJson(OkSchema) },
			401: unauthorized,
			404: notFound,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params } = await this.getValidatedData<typeof this.schema>();
		if (!(await getStore(c).deleteNode(params.id))) {
			throw new HTTPException(404, { message: "no such machine" });
		}
		return c.json({ ok: true });
	}
}

export class IssueNodeToken extends OpenAPIRoute {
	schema = {
		operationId: "issue_node_token",
		tags: ["admin"],
		summary: "Issue a new token for a machine (replaces the old one)",
		description:
			"Fallback for machines that cannot sign requests with an iroh key. The token is shown only once; the manager keeps just its hash.",
		security: admin,
		request: { params: z.object({ id: NodeId }) },
		responses: {
			200: {
				description: "The new token",
				...contentJson(z.object({ token: z.string() })),
			},
			401: unauthorized,
			404: notFound,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params } = await this.getValidatedData<typeof this.schema>();
		const { token, hash } = await generateNodeToken(params.id);
		if (!(await getStore(c).setTokenHash(params.id, hash))) {
			throw new HTTPException(404, { message: "no such machine" });
		}
		return c.json({ token });
	}
}

export class RevokeNodeToken extends OpenAPIRoute {
	schema = {
		operationId: "revoke_node_token",
		tags: ["admin"],
		summary: "Revoke a machine's token",
		security: admin,
		request: { params: z.object({ id: NodeId }) },
		responses: {
			200: { description: "Revoked", ...contentJson(OkSchema) },
			401: unauthorized,
			404: notFound,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params } = await this.getValidatedData<typeof this.schema>();
		if (!(await getStore(c).setTokenHash(params.id, null))) {
			throw new HTTPException(404, { message: "no such machine" });
		}
		return c.json({ ok: true });
	}
}
