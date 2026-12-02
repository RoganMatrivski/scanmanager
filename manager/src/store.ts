import { DurableObject } from "cloudflare:workers";

export const ROLES = ["worker", "client"] as const;
export type Role = (typeof ROLES)[number];

/** Scopes that are not machine IDs. `global` applies to every machine. */
export const SHARED_SCOPES = ["global", ...ROLES] as const;

export interface NodeRecord {
	id: string;
	role: Role;
	name: string | null;
	tokenHash: string | null;
	createdAt: number;
	lastSeen: number | null;
}

/**
 * A setting holds either a literal `value` or the name of a Cloudflare secret
 * (`secret`), which is looked up only when a machine fetches its settings.
 */
export interface ConfigEntry {
	scope: string;
	key: string;
	value: string | null;
	secret: string | null;
	updatedAt: number;
}

/**
 * A public link (`GET /f/<token>`) to one archive copy. `key` is the object
 * key relative to `ARCHIVE_STORAGE_URI`, `name` the file name it is served as.
 */
export interface LinkRecord {
	token: string;
	key: string;
	name: string;
	createdBy: string | null;
	createdAt: number;
}

const now = () => Math.floor(Date.now() / 1000);

type NodeRow = {
	id: string;
	role: Role;
	name: string | null;
	token_hash: string | null;
	created_at: number;
	last_seen: number | null;
};

type ConfigRow = {
	scope: string;
	key: string;
	value: string | null;
	secret: string | null;
	updated_at: number;
};

type LinkRow = {
	token: string;
	key: string;
	name: string;
	created_by: string | null;
	created_at: number;
};

const toLink = (r: LinkRow): LinkRecord => ({
	token: r.token,
	key: r.key,
	name: r.name,
	createdBy: r.created_by,
	createdAt: r.created_at,
});

const toNode = (r: NodeRow): NodeRecord => ({
	id: r.id,
	role: r.role,
	name: r.name,
	tokenHash: r.token_hash,
	createdAt: r.created_at,
	lastSeen: r.last_seen,
});

const toEntry = (r: ConfigRow): ConfigEntry => ({
	scope: r.scope,
	key: r.key,
	value: r.value,
	secret: r.secret,
	updatedAt: r.updated_at,
});

/**
 * Single Durable Object (named "global") holding the machine registry and
 * all settings. Everything goes through one instance, so writes are
 * serialized and reads are always consistent.
 */
export class ConfigStore extends DurableObject<Cloudflare.Env> {
	private sql: SqlStorage;

	constructor(ctx: DurableObjectState, env: Cloudflare.Env) {
		super(ctx, env);
		this.sql = ctx.storage.sql;

		this.sql.exec(`
			CREATE TABLE IF NOT EXISTS nodes (
				id TEXT PRIMARY KEY,
				role TEXT NOT NULL,
				name TEXT,
				token_hash TEXT,
				created_at INTEGER NOT NULL,
				last_seen INTEGER
			)
		`);
		this.sql.exec(`
			CREATE TABLE IF NOT EXISTS config (
				scope TEXT NOT NULL,
				key TEXT NOT NULL,
				value TEXT,
				secret TEXT,
				updated_at INTEGER NOT NULL,
				PRIMARY KEY (scope, key)
			)
		`);
		this.sql.exec(`
			CREATE TABLE IF NOT EXISTS links (
				token TEXT PRIMARY KEY,
				key TEXT NOT NULL UNIQUE,
				name TEXT NOT NULL,
				created_by TEXT,
				created_at INTEGER NOT NULL
			)
		`);
	}

	// --- nodes ---

	putNode(id: string, role: Role, name: string | null): NodeRecord {
		this.sql.exec(
			`INSERT INTO nodes (id, role, name, created_at) VALUES (?, ?, ?, ?)
			 ON CONFLICT (id) DO UPDATE SET role = excluded.role, name = excluded.name`,
			id,
			role,
			name,
			now(),
		);
		// biome-ignore lint/style/noNonNullAssertion: just inserted
		return this.getNode(id)!;
	}

	getNode(id: string): NodeRecord | null {
		const rows = this.sql
			.exec<NodeRow>("SELECT * FROM nodes WHERE id = ?", id)
			.toArray();
		return rows.length ? toNode(rows[0]) : null;
	}

	listNodes(): NodeRecord[] {
		return this.sql
			.exec<NodeRow>("SELECT * FROM nodes ORDER BY role, id")
			.toArray()
			.map(toNode);
	}

	/** Removes the node and every setting scoped to it. */
	deleteNode(id: string): boolean {
		const deleted = this.sql.exec("DELETE FROM nodes WHERE id = ?", id);
		this.sql.exec("DELETE FROM config WHERE scope = ?", id);
		return deleted.rowsWritten > 0;
	}

	setTokenHash(id: string, tokenHash: string | null): boolean {
		return (
			this.sql.exec(
				"UPDATE nodes SET token_hash = ? WHERE id = ?",
				tokenHash,
				id,
			).rowsWritten > 0
		);
	}

	touchNode(id: string): void {
		this.sql.exec("UPDATE nodes SET last_seen = ? WHERE id = ?", now(), id);
	}

	// --- config ---

	putConfig(
		scope: string,
		key: string,
		setting: { value: string; secret: null } | { value: null; secret: string },
	): ConfigEntry {
		const updatedAt = now();
		this.sql.exec(
			`INSERT INTO config (scope, key, value, secret, updated_at) VALUES (?, ?, ?, ?, ?)
			 ON CONFLICT (scope, key) DO UPDATE SET
				value = excluded.value, secret = excluded.secret,
				updated_at = excluded.updated_at`,
			scope,
			key,
			setting.value,
			setting.secret,
			updatedAt,
		);
		return { scope, key, ...setting, updatedAt };
	}

	deleteConfig(scope: string, key: string): boolean {
		return (
			this.sql.exec(
				"DELETE FROM config WHERE scope = ? AND key = ?",
				scope,
				key,
			).rowsWritten > 0
		);
	}

	listConfig(scope: string): ConfigEntry[] {
		return this.sql
			.exec<ConfigRow>(
				"SELECT * FROM config WHERE scope = ? ORDER BY key",
				scope,
			)
			.toArray()
			.map(toEntry);
	}

	/** Settings for a whole role (`global`, then the role), no machine scope. */
	configForRole(role: Role): ConfigEntry[] {
		return this.sql
			.exec<ConfigRow>(
				`SELECT * FROM config WHERE scope IN ('global', ?)
				 ORDER BY CASE scope WHEN 'global' THEN 0 ELSE 1 END, key`,
				role,
			)
			.toArray()
			.map(toEntry);
	}

	/**
	 * Settings that apply to a node, lowest precedence first:
	 * `global`, then the node's role, then the node itself.
	 */
	configFor(node: NodeRecord): ConfigEntry[] {
		return this.sql
			.exec<ConfigRow>(
				`SELECT * FROM config WHERE scope IN ('global', ?, ?)
				 ORDER BY CASE scope WHEN 'global' THEN 0 WHEN ? THEN 1 ELSE 2 END, key`,
				node.role,
				node.id,
				node.role,
			)
			.toArray()
			.map(toEntry);
	}

	// --- links ---

	/**
	 * Links `key` under `token`. A key gets one link only: when it already
	 * has one, that link is returned and `token` is not used.
	 */
	putLink(
		token: string,
		key: string,
		name: string,
		createdBy: string | null,
	): LinkRecord {
		this.sql.exec(
			`INSERT INTO links (token, key, name, created_by, created_at) VALUES (?, ?, ?, ?, ?)
			 ON CONFLICT (key) DO NOTHING`,
			token,
			key,
			name,
			createdBy,
			now(),
		);
		return toLink(
			this.sql.exec<LinkRow>("SELECT * FROM links WHERE key = ?", key).one(),
		);
	}

	getLink(token: string): LinkRecord | null {
		const rows = this.sql
			.exec<LinkRow>("SELECT * FROM links WHERE token = ?", token)
			.toArray();
		return rows.length ? toLink(rows[0]) : null;
	}

	listLinks(): LinkRecord[] {
		return this.sql
			.exec<LinkRow>("SELECT * FROM links ORDER BY created_at DESC")
			.toArray()
			.map(toLink);
	}

	deleteLink(token: string): boolean {
		return (
			this.sql.exec("DELETE FROM links WHERE token = ?", token).rowsWritten > 0
		);
	}
}
