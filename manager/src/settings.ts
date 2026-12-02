import type { ConfigEntry } from "./store";

/**
 * Merges settings (lowest precedence first) into plain values, reading
 * `{"secret": NAME}` entries from the manager's Cloudflare secrets.
 *
 * A more specific scope pointing at an unset secret hides the broader value
 * too, so nobody silently gets the wrong one; such keys end up in `missing`.
 */
export function resolveSettings(entries: ConfigEntry[], env: unknown) {
	const secrets = env as Record<string, unknown>;
	const values: Record<string, string> = {};
	const missing = new Set<string>();
	for (const e of entries) {
		const value = e.secret === null ? e.value : secrets[e.secret];
		if (typeof value === "string") {
			values[e.key] = value;
			missing.delete(e.key);
		} else {
			delete values[e.key];
			missing.add(e.key);
			console.warn(
				`setting ${e.scope}/${e.key}: secret ${e.secret} is not set`,
			);
		}
	}
	return { values, missing: [...missing] };
}
