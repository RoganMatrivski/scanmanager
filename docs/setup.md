# Production setup

Rule of thumb: **passwords live as Cloudflare secrets in the manager, settings
live in the manager, and each machine only gets `MANAGER_URL`.**

1. [External services](#1-external-services): Redis, Backblaze B2, Paperless
2. [Manager](#2-manager): secrets and deploy
3. [Settings](#3-settings): what workers and clients get
4. [Machines](#4-machines): register and run the client and workers
5. [Local development](#local-development)

## 1. External services

### Redis (the job queue)

Create two logins and use TLS when Redis is reachable from outside. The ACL
commands are in [`redis.md`](redis.md):

- `scanmanager-worker`: full access to the queue
- `scanmanager-client`: can only add jobs and check its own

### Backblaze B2 (storage)

See [`storage.md`](storage.md):

- a bucket
- an application key **restricted to that bucket**, read and write
- the lifecycle rule on `tmp/` (hide after 7 days, delete hidden after 1).
  **Required on B2**: deletes only hide files, so without it every temp file
  stays and is billed.

### Paperless-ngx (3.5.1)

An API token, ideally for a dedicated user: in the web UI (profile → API
token), or

```sh
curl -X POST -d "username=<user>&password=<pass>" https://<paperless>/api/token/
```

## 2. Manager

```sh
cd manager
npm install
npx wrangler secret put ADMIN_TOKEN          # long random string, for you only
npx wrangler secret put WORKER_REDIS_URL     # rediss://scanmanager-worker:<pw>@<host>:<port>/0
npx wrangler secret put CLIENT_REDIS_URL     # rediss://scanmanager-client:<pw>@<host>:<port>/0
npx wrangler secret put B2_KEY_ID
npx wrangler secret put B2_APPLICATION_KEY
npx wrangler secret put PAPERLESS_API_KEY
npm run deploy                               # prints the URL, e.g. https://scanmanager-manager.<account>.workers.dev
```

### How the secrets are scoped

- They belong to **this Worker only** (`scanmanager-manager`). Other Workers
  in the same Cloudflare account can't read them.
- Wrangler environments (e.g. `[env.staging]` in `wrangler.toml`) are
  separate Workers with their own secrets: `wrangler secret put X --env staging`.
- Deploys don't touch them. To change one, run `wrangler secret put` again;
  machines pick up the new value the next time they fetch their settings
  (at restart).
- `wrangler dev` doesn't use them; it reads `manager/.dev.vars` or `--var`.
- Cloudflare's account-wide Secrets Store isn't supported: its secrets are
  read with an async `get()`, while the manager only reads plain string
  values.

## 3. Settings

Settings are stored in the manager by scope: `global`, `worker`, `client`, or
one machine's ID (the most specific wins). `{"secret": "NAME"}` points at a
Cloudflare secret instead of storing the value.

```sh
M=https://scanmanager-manager.<account>.workers.dev
A="Authorization: Bearer <ADMIN_TOKEN>"
put() { curl -s -X PUT -H "$A" -H 'content-type: application/json' "$M/config/$1/$2" -d "$3"; echo; }

# region from the B2 bucket page, e.g. us-west-004
B2='endpoint=https://s3.<region>.backblazeb2.com&region=<region>'

# workers
put worker REDIS_URL                             '{"secret":"WORKER_REDIS_URL"}'
put worker APP_STORAGE_URI                       "{\"value\":\"s3://<bucket>/tmp?$B2\"}"
put worker APP_STORAGE_OPT_ACCESS_KEY_ID         '{"secret":"B2_KEY_ID"}'
put worker APP_STORAGE_OPT_SECRET_ACCESS_KEY     '{"secret":"B2_APPLICATION_KEY"}'
put worker ARCHIVE_STORAGE_URI                   "{\"value\":\"s3://<bucket>/archive?$B2\"}"
put worker ARCHIVE_STORAGE_OPT_ACCESS_KEY_ID     '{"secret":"B2_KEY_ID"}'
put worker ARCHIVE_STORAGE_OPT_SECRET_ACCESS_KEY '{"secret":"B2_APPLICATION_KEY"}'
put worker PAPERLESS_URL                         '{"value":"https://<paperless>"}'
put worker PAPERLESS_API_KEY                     '{"secret":"PAPERLESS_API_KEY"}'
# put worker PAPERLESS_TIMEOUT_SECS              '{"value":"300"}'   # optional
# put worker PAPERLESS_RAW_SCAN_FIELD            '{"value":"1"}'     # optional, see below

# clients
put client REDIS_URL                             '{"secret":"CLIENT_REDIS_URL"}'
```

Check with `curl -H "$A" $M/config/worker` (secrets show only by name).

| Setting | Scope | Meaning |
|---|---|---|
| `REDIS_URL` | `worker`, `client` | The queue; each role gets its own login |
| `APP_STORAGE_URI` | `worker` | Temp storage shared by all workers (`tmp/`) |
| `ARCHIVE_STORAGE_URI` | `worker` | Archive copies (`archive/`) |
| `*_STORAGE_OPT_ACCESS_KEY_ID`, `*_STORAGE_OPT_SECRET_ACCESS_KEY` | `worker` | Storage credentials |
| `PAPERLESS_URL`, `PAPERLESS_API_KEY` | `worker` | Paperless upload; without `PAPERLESS_URL` the step is skipped |
| `PAPERLESS_TIMEOUT_SECS` | `worker` | How long to wait for Paperless to consume a document (default 300) |
| `PAPERLESS_RAW_SCAN_FIELD` | `worker` | ID of a Paperless custom field (URL or text) that gets a link to the scan's archive copy; unset: no link |

### Raw scan links

With `PAPERLESS_RAW_SCAN_FIELD` set, every new document gets a link to its
archive copy in that custom field, e.g. `https://<manager>/f/<token>`.

- Create the field in Paperless first (Settings → Custom fields, type
  **URL**), and take its ID from `/api/custom_fields/`. The worker refuses
  to start if the field doesn't exist or can't hold a link.
- The manager serves the file itself, reading it from storage with the
  worker's `ARCHIVE_STORAGE_*` settings (`s3://` only). The bucket stays
  private and the link doesn't expire.
- **Anyone with a link can open that file.** The token is random and can't
  be guessed, but treat the link like the file. Revoke one with
  `curl -X DELETE -H "$A" $M/links/<token>`; list them with
  `curl -H "$A" $M/links`.
- Only documents added after it is set get a link.
- Needs a manager: without `MANAGER_URL` (local development) documents get
  no link.

Don't set `*_STORAGE_OPT_ROOT` together with an `s3://` URI: it replaces the
folder in the URI.

## 4. Machines

Run them with Docker: copy [`docker/compose.example.yml`](../docker/compose.example.yml)
to each machine, keep the services that machine runs, and set `MANAGER_URL`.
It uses the released images, `ghcr.io/roganmatrivski/scanmanager-client` and
`-worker` (amd64 and arm64, tagged `latest` and per version, e.g. `1.2.3`);
pin a version for production. Then register each one:

```sh
docker compose run --rm client id     # prints a 64-character ID
curl -X PUT -H "$A" -H 'content-type: application/json' \
  "$M/nodes/<id>" -d '{"role":"client","name":"office-scanner"}'

docker compose run --rm worker id
curl -X PUT -H "$A" -H 'content-type: application/json' \
  "$M/nodes/<id>" -d '{"role":"worker","name":"worker-1"}'

docker compose up -d
docker compose logs -f                # look for "Loaded settings from the manager"
```

What a machine can set locally (everything else comes from the manager):

| Variable | Machine | Default | When to set it |
|---|---|---|---|
| `MANAGER_URL` | both | — | Always |
| `PUID` / `PGID` | both | 10001 | Client: the scan folder's owner. Worker: rarely |
| `WATCH_POLL` | client | off | `true` on Docker Desktop, or when the scan folder is an SMB/NFS share |
| `WATCH_DIR` / `DONE_DIR` / `FAILED_DIR` | client | `/scans`, `/scans/done`, `/scans/failed` | Rarely; mount the scanner folder at `/scans` instead |
| `MAX_ROUNDS` | client | 0 (retry forever) | To give up on a file after N dead jobs |
| `WORKER_CONCURRENCY` | worker | 1 | Leave it at 1 |
| `IROH_PORT` | both | random | Worker with a public IP: a fixed UDP port to open, see below |
| `MANAGER_TOKEN` | both | — | Only for a machine using a token instead of its key |
| `SCANMANAGER_STATE_DIR` | both | `/data` in Docker | Rarely |

Watch out for:

- **Scan folder permissions.** The client must be able to write to the scan
  folder (it moves files to `done/` and `failed/`). Set `PUID`/`PGID` to
  the folder's owner (`stat -c '%u %g' ./scans`); the container hands its
  `/data` volume to that user and runs as it. Without them it runs as
  10001:10001. The client refuses to start if it can't write the folders.
- **One `/data` per worker.** The machine key in it is the worker's identity.
  For more workers, copy the service with its own volume; don't use
  `--scale` with one shared volume (a second worker on the same `/data`
  refuses to start).
- **Removing a machine** (`DELETE /nodes/<id>`) stops it at its next start,
  but it keeps the passwords it already fetched. If a machine is lost,
  change those passwords too.

### Direct connections

Client and worker try to connect directly (hole punching) and fall back to
iroh's public relays, which are rate-limited: large scans then transfer
slowly. Hole punching often fails behind Docker's own NAT plus a home router.

If the worker has a public IP (e.g. a cloud VM), give it a fixed port and open
it. The client then always reaches it directly, whatever its own network:

```yaml
  worker:
    environment:
      IROH_PORT: "60441"
    ports:
      - "60441:60441/udp"
```

Allow inbound UDP on that port in the cloud firewall (on Oracle Cloud: the
VCN security list, plus the image's own iptables rules:
`sudo iptables -I INPUT -p udp --dport 60441 -j ACCEPT`). `network_mode: host`
instead of `ports:` works too. The client needs no open ports.

## Local development

Without `MANAGER_URL`, the worker and client read their settings from the
environment or a `.env` file; `worker/.env.example` lists the names. For
Redis, S3 and Paperless on your own machine, see [`testing.md`](testing.md).
