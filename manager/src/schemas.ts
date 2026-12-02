import { z } from "zod";
import { ROLES, SHARED_SCOPES } from "./store";

/**
 * Machine IDs: lowercase letters, digits and dashes. A machine that signs its
 * requests uses its iroh key (64 hex chars) as its ID.
 */
export const NodeId = z
	.string()
	.regex(/^[a-z0-9][a-z0-9-]{0,63}$/)
	.refine((id) => !(SHARED_SCOPES as readonly string[]).includes(id), {
		message: `${SHARED_SCOPES.join(", ")} are reserved`,
	})
	.openapi({
		description:
			"Machine ID. For machines that sign requests, the hex-encoded iroh (ed25519) public key.",
	});

export const Scope = z
	.string()
	.regex(/^[a-z0-9][a-z0-9-]{0,63}$/)
	.openapi({
		description:
			"`global` (every machine), `worker`, `client`, or a machine ID. More specific scopes win.",
	});

export const ConfigKey = z
	.string()
	.regex(/^[A-Za-z0-9_.-]{1,128}$/)
	.openapi({ description: "Setting name, e.g. `REDIS_URL`" });

export const RoleSchema = z.enum(ROLES);

export const NodeSchema = z
	.object({
		id: z.string(),
		role: RoleSchema,
		name: z.string().nullable(),
		hasToken: z.boolean(),
		createdAt: z.number().int(),
		lastSeen: z.number().int().nullable(),
	})
	.openapi("Node");

export const SecretName = z
	.string()
	.regex(/^[A-Z][A-Z0-9_]{0,127}$/)
	.refine((name) => name !== "ADMIN_TOKEN", {
		message: "ADMIN_TOKEN cannot be handed out",
	})
	.openapi({
		description:
			"Name of a Cloudflare secret (`wrangler secret put <NAME>`, or `.dev.vars` locally)",
	});

export const ConfigEntrySchema = z
	.object({
		scope: z.string(),
		key: z.string(),
		value: z.string().nullable().openapi({
			description: "Literal value, or null when the setting points at a secret",
		}),
		secret: z.string().nullable().openapi({
			description:
				"Cloudflare secret the value is read from when a machine fetches its settings",
		}),
		updatedAt: z.number().int(),
	})
	.openapi("ConfigEntry");

export const PutConfigBody = z
	.object({
		value: z.string().optional().openapi({ description: "Literal value" }),
		secret: SecretName.optional(),
	})
	.refine((b) => (b.value === undefined) !== (b.secret === undefined), {
		message: "set exactly one of value or secret",
	})
	.openapi("PutConfig");

export const ResolvedConfigSchema = z
	.object({
		node: z.object({
			id: z.string(),
			role: RoleSchema,
			name: z.string().nullable(),
		}),
		config: z.record(z.string(), z.string()),
		missing: z.array(z.string()).openapi({
			description:
				"Settings that point at a Cloudflare secret which is not set. They are left out of `config`.",
		}),
	})
	.openapi("ResolvedConfig");

export const LinkToken = z
	.string()
	.regex(/^[A-Za-z0-9_-]{32}$/)
	.openapi({ description: "Random token of a public link" });

export const LinkSchema = z
	.object({
		token: LinkToken,
		url: z
			.string()
			.openapi({ description: "The public link, `<manager>/f/<token>`" }),
		key: z
			.string()
			.openapi({ description: "Object key in the archive storage" }),
		name: z.string().openapi({ description: "File name it is served as" }),
		createdBy: z
			.string()
			.nullable()
			.openapi({ description: "Machine that created it" }),
		createdAt: z.number().int(),
	})
	.openapi("Link");

export const ErrorSchema = z
	.object({ error: z.string() })
	.openapi("Error");

export const OkSchema = z.object({ ok: z.boolean() }).openapi("Ok");
