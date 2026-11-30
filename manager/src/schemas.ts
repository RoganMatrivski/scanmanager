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

export const ConfigEntrySchema = z
	.object({
		scope: z.string(),
		key: z.string(),
		value: z.string(),
		updatedAt: z.number().int(),
	})
	.openapi("ConfigEntry");

export const ResolvedConfigSchema = z
	.object({
		node: z.object({
			id: z.string(),
			role: RoleSchema,
			name: z.string().nullable(),
		}),
		config: z.record(z.string(), z.string()),
	})
	.openapi("ResolvedConfig");

export const ErrorSchema = z
	.object({ error: z.string() })
	.openapi("Error");

export const OkSchema = z.object({ ok: z.boolean() }).openapi("Ok");
