import { contentJson, OpenAPIRoute } from "chanfana";
import { HTTPException } from "hono/http-exception";
import { z } from "zod";
import { type AppContext, authenticateNode, getStore, requireAdmin } from "../auth";
import {
	ConfigEntrySchema,
	ConfigKey,
	ErrorSchema,
	OkSchema,
	PutConfigBody,
	ResolvedConfigSchema,
	Scope,
} from "../schemas";
import { resolveSettings } from "../settings";

const admin = [{ adminToken: [] }];
const node: Record<string, string[]>[] = [{ nodeSignature: [] }, { nodeToken: [] }];

const unauthorized = {
	description: "Missing or invalid credentials",
	...contentJson(ErrorSchema),
};

export class GetMyConfig extends OpenAPIRoute {
	schema = {
		operationId: "get_config",
		tags: ["node"],
		summary: "Settings for the calling machine",
		description:
			"Merges `global`, the machine's role (`worker`/`client`) and the machine's own scope. More specific scopes win.",
		security: node,
		responses: {
			200: { description: "Merged settings", ...contentJson(ResolvedConfigSchema) },
			401: unauthorized,
		},
	};

	async handle(c: AppContext) {
		const me = await authenticateNode(c);
		const entries = await getStore(c).configFor(me);

		const { values, missing } = resolveSettings(entries, c.env);

		return c.json({
			node: { id: me.id, role: me.role, name: me.name },
			config: values,
			missing,
		});
	}
}

export class ListScopeConfig extends OpenAPIRoute {
	schema = {
		operationId: "list_scope_config",
		tags: ["admin"],
		summary: "List the settings stored in one scope",
		security: admin,
		request: { params: z.object({ scope: Scope }) },
		responses: {
			200: { description: "Settings", ...contentJson(z.array(ConfigEntrySchema)) },
			401: unauthorized,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params } = await this.getValidatedData<typeof this.schema>();
		return c.json(await getStore(c).listConfig(params.scope));
	}
}

export class PutConfig extends OpenAPIRoute {
	schema = {
		operationId: "put_config",
		tags: ["admin"],
		summary: "Set a setting",
		description:
			"Give either `value` (stored in the manager) or `secret` (the name of a Cloudflare secret, read when a machine fetches its settings).",
		security: admin,
		request: {
			params: z.object({ scope: Scope, key: ConfigKey }),
			body: contentJson(PutConfigBody),
		},
		responses: {
			200: { description: "The stored setting", ...contentJson(ConfigEntrySchema) },
			401: unauthorized,
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params, body } = await this.getValidatedData<typeof this.schema>();
		const setting =
			body.secret !== undefined
				? { value: null, secret: body.secret }
				: { value: body.value ?? "", secret: null };
		return c.json(await getStore(c).putConfig(params.scope, params.key, setting));
	}
}

export class DeleteConfig extends OpenAPIRoute {
	schema = {
		operationId: "delete_config",
		tags: ["admin"],
		summary: "Remove a setting",
		security: admin,
		request: { params: z.object({ scope: Scope, key: ConfigKey }) },
		responses: {
			200: { description: "Removed", ...contentJson(OkSchema) },
			401: unauthorized,
			404: { description: "No such setting", ...contentJson(ErrorSchema) },
		},
	};

	async handle(c: AppContext) {
		await requireAdmin(c);
		const { params } = await this.getValidatedData<typeof this.schema>();
		if (!(await getStore(c).deleteConfig(params.scope, params.key))) {
			throw new HTTPException(404, { message: "no such setting" });
		}
		return c.json({ ok: true });
	}
}
