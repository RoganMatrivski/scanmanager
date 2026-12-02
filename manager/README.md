# scanmanager-manager

Settings server for ScanManager, running as a Cloudflare Worker. Workers and
clients are given only this URL. They fetch everything else (Redis URL,
storage, Paperless keys) from `GET /config`.

Interactive API docs: `/docs`. Spec: `/openapi.json` (a copy is kept in
`openapi.json`, which `core` builds its Rust client from).

## Concepts

**Machines** (`/nodes`) are registered by an admin with a role, `worker` or
`client`. A machine's ID is its iroh public key in hex (64 chars) when it
signs its requests, or any short name (`[a-z0-9-]`) when it uses a token.

**Settings** (`/config`) live in a scope:

| Scope        | Applies to                  |
|--------------|-----------------------------|
| `global`     | every machine               |
| `worker`     | every worker                |
| `client`     | every client                |
| a machine ID | that one machine            |

`GET /config` merges them for the caller, lowest precedence first:
`global` → role → machine.

A setting holds either a literal `value` or a `secret`: the name of a
Cloudflare secret, read only when a machine fetches its settings. Use secrets
for passwords so they are never stored in the Durable Object and never show up
in admin listings. If the secret isn't set, the key is left out of `config`
and listed in `missing` (and it hides any broader-scope value for that key).

## Authentication

| Who            | How |
|----------------|-----|
| Admin          | `Authorization: Bearer <ADMIN_TOKEN>` |
| Machine (main) | Signed with its iroh (ed25519) key, see below |
| Machine (fallback) | `Authorization: Bearer <machine id>.<secret>` from `POST /nodes/{id}/token` |

### Signed requests

Headers:

- `X-Node-Id`: hex public key (= the machine ID)
- `X-Timestamp`: unix seconds; must be within 300 s of the manager's clock
- `X-Signature`: hex ed25519 signature over these UTF-8 bytes:

```text
scanmanager-v1
<METHOD>
<path and query, e.g. /config>
<X-Timestamp>
<hex SHA-256 of the body; of empty input when there is no body>
```

Lines are joined with `\n` and there is no trailing newline.
`scripts/smoke.mjs` has a working Node implementation.

A captured signed request can be replayed for up to 5 minutes. Machines only
read (`GET /config`), and the response goes back over TLS, so a replay gains
nothing the attacker didn't already see.

## Setup

The full production setup (Redis, Backblaze B2, Paperless, secrets,
settings, machines) is in [`docs/setup.md`](../docs/setup.md).

```sh
npm install
cp .dev.vars.example .dev.vars          # local secrets for `npm run dev`
npm run dev
```

Production:

```sh
npx wrangler secret put ADMIN_TOKEN     # long random string
npx wrangler secret put WORKER_REDIS_URL
npx wrangler secret put CLIENT_REDIS_URL
npm run deploy
```

Then register machines and settings, for example:

```sh
M=https://scanmanager-manager.<account>.workers.dev
A="Authorization: Bearer $ADMIN_TOKEN"

# a worker that signs with its key; get its ID on that machine with
#   scanmanager-worker id
curl -X PUT -H "$A" -H 'content-type: application/json' \
  "$M/nodes/<id>" -d '{"role":"worker","name":"scan-box-1"}'

# a client that uses a token instead
curl -X PUT -H "$A" -H 'content-type: application/json' \
  "$M/nodes/office-scanner" -d '{"role":"client"}'
curl -X POST -H "$A" "$M/nodes/office-scanner/token"   # shown once

# settings
curl -X PUT -H "$A" -H 'content-type: application/json' \
  "$M/config/worker/REDIS_URL" -d '{"secret":"WORKER_REDIS_URL"}'
curl -X PUT -H "$A" -H 'content-type: application/json' \
  "$M/config/client/REDIS_URL" -d '{"secret":"CLIENT_REDIS_URL"}'
curl -X PUT -H "$A" -H 'content-type: application/json' \
  "$M/config/worker/APP_STORAGE_URI"   -d '{"value":"s3://<bucket>/tmp?endpoint=https://s3.<region>.backblazeb2.com&region=<region>"}'
curl -X PUT -H "$A" -H 'content-type: application/json'   "$M/config/worker/APP_STORAGE_OPT_SECRET_ACCESS_KEY" -d '{"secret":"B2_APPLICATION_KEY"}'
```

Storage setup (Backblaze B2 and other S3-compatible services) is in
[`docs/storage.md`](../docs/storage.md).

Clients should get a Redis login that can only add jobs; see
[`docs/redis.md`](../docs/redis.md).

## Public links

Workers ask for a permanent link to each archive copy and put it in a
Paperless custom field (`PAPERLESS_RAW_SCAN_FIELD`, see
[`docs/setup.md`](../docs/setup.md#raw-scan-links)):

| Endpoint | Who | What |
|---|---|---|
| `POST /links` `{"key","name"}` | workers | Link to `key` in the archive storage, served as `name`. One link per key: asking again returns the same one |
| `GET /f/<token>` | anyone with the link | The file, streamed from storage (`Range` works) |
| `GET /links` | admin | All links, newest first |
| `DELETE /links/<token>` | admin | Revoke a link (the file stays) |

The manager reads the file with the `worker` settings `ARCHIVE_STORAGE_URI`
(`s3://` only) and `ARCHIVE_STORAGE_OPT_ACCESS_KEY_ID` /
`_SECRET_ACCESS_KEY`, so storage is configured once, for the workers.
`GET /f/<token>` isn't in the OpenAPI spec: it returns files, for browsers.

## On the machines

Workers and clients need only the manager URL. The client works the same way
(`scanmanager-client id`, registered with role `client`); see
[`client/README.md`](../client/README.md). For Docker, see
[`docker/compose.example.yml`](../docker/compose.example.yml).

A worker:

```sh
scanmanager-worker id                          # 1. print the ID, register it (above)
MANAGER_URL=https://... scanmanager-worker work   # 2. run
```

On start it fetches `GET /config` (signed), then saves the result next to its
key in the state directory (`--state-dir`, default
`<local data dir>/scanmanager/worker`). If the manager can't be reached it
starts from that saved copy. If the manager refuses (machine removed, wrong
role), it doesn't start. Without `MANAGER_URL` the worker reads its settings
from the environment / `.env`, for development.

From Rust, `scanmanager_core::Config::load` does all of this, and
`scanmanager_core::manager::client(url, Auth::...)` gives a signed client for
any endpoint.

## Development

```sh
npx tsc --noEmit -p .        # type check
npm run cf-typegen           # after changing wrangler.toml or .dev.vars
npx wrangler dev --var SMOKE_SECRET:smoke-value
node scripts/smoke.mjs       # end-to-end check against the dev server
```

After changing routes, regenerate the spec while `npm run dev` is running and
rebuild `core`:

```sh
curl -s http://127.0.0.1:8787/openapi.json > openapi.json
cargo check -p scanmanager-core
```

The spec must stay OpenAPI 3.0 (`openapiVersion: "3"` in `src/index.ts`);
progenitor can't read 3.1.

## Layout

| File               | Purpose |
|--------------------|---------|
| `src/index.ts`     | Hono app, routes, OpenAPI setup |
| `src/auth.ts`      | Admin token, signed requests, machine tokens |
| `src/store.ts`     | `ConfigStore` Durable Object (SQLite): machines, settings and links |
| `src/settings.ts`  | Merging settings and reading the secrets they point at |
| `src/schemas.ts`   | Zod schemas shared by the routes |
| `src/routes/`      | Endpoint classes (chanfana) |
| `scripts/smoke.mjs`| End-to-end check |
