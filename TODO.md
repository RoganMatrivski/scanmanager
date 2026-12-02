# ScanManager TODO

_Last updated: 2026-11-30 (Phases 0–7 done)_

## How it fits together

There are three kinds of programs:

- **Client**: the machine that has the scanned files. When a new scan shows up, it puts a small job ticket on the Redis queue. The ticket only describes the file (name, size, hash). The file itself stays on the client.
- **Worker** (you can run several): picks up a ticket, downloads the file directly from the client over iroh, processes it, uploads the result to storage and Paperless, then tells the client it can delete its copy.
- **Manager** (a Cloudflare Worker): a central settings server. Every client and worker is given only the manager's URL. Everything else (Redis address, storage, Paperless keys) it asks the manager for.

```
                 ┌───────────── manager (settings) ─────────────┐
                 │   Nodes only know this URL; they ask it for   │
                 │   everything else.                            │
                 └──────▲───────────────────────────▲────────────┘
                        │                           │
   client ── job ticket ──► Redis queue ──► worker(s) ──► S3 storage + Paperless
  (has the files) ◄──── iroh: "send me the file" / "you can delete it" ────
```

Files are kept in shared storage (S3-compatible in production, e.g. Backblaze B2; a local folder while developing; see `docs/storage.md`). It has to be shared because one step of a job might run on worker A and the next step on worker B.

Each job goes through these steps:

1. **fetch**: download the file from the client
2. **prepare**: straighten the image, then make the archive copy and the OCR copy
3. **paperless**: upload it to Paperless
4. **release**: tell the client it can delete its copy
5. **finish**: clean up temporary files

The pipeline is `fetch → prepare → paperless → release → finish` (release runs after Paperless, once everything is stored).

---

## Phase 0: Finish moving the code over from `D:\apalis-test` ✅

- [x] Fix `worker/Cargo.toml`: dependencies are in the right section, the self-dependency and the duplicate line are gone.
- [x] Move the `[profile.dev.package.backtrace]` setting to the root `Cargo.toml`.
- [x] Check that image rotation is the right way round. The code in `imgproc/src/orient.rs` was correct: 12 of 12 rotated samples came out upright.
- [x] Delete leftovers: `dummy/`, `worker/src/apalistests.rs`, the empty `ingest.rs`, stray PNGs, and unused imports.
- [x] Make `D:\scanmanager` a single git repo with a `.gitignore`, and commit.
- [x] `imgproc` now turns on serde's `derive` feature itself. Before, it only compiled because another crate happened to turn it on.
- [ ] Archive `D:\apalis-test` (do by hand).

## Phase 1: Put shared data types in `core` ✅

- [x] The duplicate `FileData` in `core` is deleted. The worker's copy is now the only one.
- [x] **The queue has a fixed name** (`core::QUEUE`, used through `core::redis_config()`), so the Rust type's path no longer matters.
- [x] `core::ingest::IngestJob` is the job ticket (which client has the file, its hash, name, size). Done in Phase 7.

## Phase 2: Real storage (S3-compatible) ✅

- [x] S3, GCS, Azure and B2 support turned on in `worker/Cargo.toml` (plus local folder and in-memory).
- [x] `Storage::from_env_prefixed(prefix)` in `storage.rs` reads `<PREFIX>_URI` and `<PREFIX>_OPT_*` settings.
- [x] `statics.rs` builds `APP_STORAGE` and `ARCHIVE_STORAGE` from those settings and retries automatically on failure.
- [x] `worker/.env.example` shows the local-dev defaults.
- [ ] Test against a real Backblaze B2 bucket.
- [ ] Add the `tmp/` lifecycle rule to the bucket (do by hand, see `docs/storage.md`). On Backblaze B2 this is required, not just a safety net: deletes only hide files, so without it `tmp/` keeps every temp file ever written.

## Phase 3: Make the pipeline actually correct ✅

The pipeline is now `prepare → paperless → finish`.

- [x] `orient` and `process` are combined into one `prepare` step, so the image isn't uploaded and downloaded again in between.
- [x] The archive copy is saved to archive storage as `<original name>.<ext>`. If an identical file is already there it's reused; if a different file has that name, the new one gets `<name>-<8 hex chars>.<ext>`.
- [x] The OCR copy is saved as `<original name>.jpg` (colour) or `.tif` (the archive TIFF: grey, palette, black and white), with the scan's DPI recorded, and that name is used for the Paperless upload. Temporary keys stay random (UUID).
- [x] The format mismatch is gone: `paperless` reads the plain WebP bytes.
- [x] The `paperless` step is hooked into the pipeline. If `PAPERLESS_URL` isn't set it skips with a warning. It waits for Paperless to finish by polling `/api/tasks/?task_id=`.
- [x] A retry can't create duplicates: after uploading, the step saves a small `<key>.paperless` marker with the task ID and checks it first next time. (A checksum lookup doesn't work: Paperless 3+ accepts duplicates by default, and its checksum format changes between versions.)
- [x] `finish` deletes the temporary file and the marker.
- [x] Tested against Paperless-ngx 3.5.1 (`docker/compose.test.yml`, `docs/testing.md`): upload, resume after a crash without a duplicate, retry on 401/outage, fatal on a failed consumption.

## Phase 4: Running several workers safely ✅

- [x] Each worker takes one job at a time. The default of 10 let one worker grab the whole backlog while the others sat idle (tested: 8/0 split before, 9/5 after). Batch size alone wasn't enough (one worker still ran 4 jobs at once in the Phase 7 tests); since then `worker work --concurrency` (default 1) limits it.
- [x] If a worker crashes mid-job, the job goes back on the queue after about 30 seconds (heartbeat every 10s, 3 missed). Tested: killed one worker, the other finished all 7 jobs.
- [x] Every step is safe to run twice (fixed archive/OCR names, Paperless marker, deletes that don't fail if the file is already gone).
- [x] Each worker gets a unique name (`scanmanager-worker-<host>-<random>`, or `--name`).
- [x] `worker work` and `worker enqueue <paths>` (removed in Phase 7; the client queues files now) commands replace the hard-coded test in `worker/src/main.rs`.
- [x] Each worker has its own key (Phase 6), which is also its iroh identity (Phase 7), and is registered with the manager.

## Phase 5: Turn the manager into a proper settings server ✅

- [x] `POST /handler` is replaced by named settings: `PUT /config/:scope/:key`, where scope is `global`, `worker`, `client`, or a machine ID. Machines are registered with a role through `/nodes`.
- [x] `GET /config` returns the settings for whoever is asking: `global`, then their role, then the machine itself (more specific wins).
- [x] **Authentication.** Machines sign requests with their iroh (ed25519) key; their ID is the hex public key. Fallback: a per-machine token (only its hash is stored). Admin calls use the `ADMIN_TOKEN` secret. The signing format is in `manager/README.md`.
- [x] Secrets: a setting can point at a Cloudflare secret (`{"secret": "NAME"}`) instead of holding the value. It is read only when a machine fetches its settings.
- [x] Limited Redis login for clients: an enqueue-only ACL in `docs/redis.md`, tested on Redis 7 (enqueue works, everything else is refused, also through Lua). `rediss://` (TLS) now works in `core`.
- [x] `manager/openapi.json` and the Rust client in `core` are regenerated (the spec is now forced to OpenAPI 3.0, which progenitor needs).
- [x] The manager changes from before (wrangler config, chanfana, storage) were already in the baseline commit.
- [ ] Create the client and worker logins on the real Redis and turn on TLS (do by hand, see `docs/redis.md`).
- [ ] Set `ADMIN_TOKEN` and the Redis secrets with `wrangler secret put`, then deploy (do by hand).

## Phase 6: Load settings from the manager (Rust side) ✅

- [x] `core::Config::fetch(manager_url, &key)` downloads the settings with a signed request. Every call through the generated client is signed by a progenitor hook (`core::manager::sign_request`), and `core::manager::client(url, Auth::…)` also covers token and admin calls.
- [x] Each machine has its own key (`core::identity::NodeKey`), created on first start in the state directory. It's a plain ed25519 key in the same format iroh uses, so Phase 7 can make it the iroh key and each machine keeps a single identity. `worker id` prints the ID to register.
- [x] `core::Config::load` saves the last working settings to disk and uses them when the manager can't be reached (network error, timeout, 5xx). A refusal (4xx, e.g. the machine was removed) doesn't fall back, so removing a machine still stops it.
- [x] The worker takes its settings from the manager when `MANAGER_URL` is set, and from the environment / `.env` otherwise (development). Storage and Paperless are set up once at startup, so a bad setting fails immediately. The Paperless wait is now `PAPERLESS_TIMEOUT_SECS`.
- [ ] Re-fetch settings while running (today: at startup only, so a change needs a restart).

## Phase 7: Getting files from the client (iroh) ✅

- [x] The client program (`client/`, Rust): watches a folder with `notify` (`--poll` for Docker Desktop / SMB / NFS mounts), waits until a file stops changing, copies it into its iroh-blobs store, and queues a job ticket. One file = one job; images only. See `client/README.md`.
- [x] Each waiting file has a "keep" tag in the blob store (`pending/<file name>`) so it isn't cleaned up before a worker has it.
- [x] Release message over iroh (`scanmanager/release/1`): the client drops the tag (the stored copy is garbage-collected) and moves the original to `done/`.
- [x] Worker `fetch` step downloads the file by hash. apalis-redis only retries 25 times within ~10 minutes, so retrying "with increasing waits" is done by the client: it follows its jobs and queues a dead one again after 5 min, doubling up to 6 h, forever by default (`MAX_ROUNDS` to cap it).
- [x] Fatal vs. retryable errors: the worker ends jobs that can't succeed (undecodable image, Paperless rejecting the document, malformed ticket) with apalis' `AbortError`; the client sees `Killed` and moves the file to `failed/` right away instead of retrying.
- [x] Worker `release` step runs after Paperless, is retried by apalis and harmless if repeated.
- [x] The same file isn't processed twice: the client queues each hash once at a time, and `fetch` skips hashes the worker has already stored (`ingest/<hash>.done` marker), so a lost release never means a second archive or Paperless upload.
- [x] Docker: `docker/Dockerfile` (targets `client` and `worker`) and `docker/compose.example.yml`. Tested on Docker Desktop.
- [x] The client's Redis login can check its own jobs (two read-only selectors added in `docs/redis.md`).
- [ ] Run a client and workers on separate real machines (only tested on one PC so far).
- [ ] Clean up `ingest/*.done` markers: they live in the temp storage, so the planned 7-day bucket rule removes them.

## Phase 8: Link each Paperless document to its scan ✅

- [x] Manager: `POST /links` (workers) gives a permanent random-token link `/f/<token>` to an archive copy; `GET /f/<token>` streams it from the private bucket using the workers' `ARCHIVE_STORAGE_*` settings. Admins can list and revoke links.
- [x] Worker: with `PAPERLESS_RAW_SCAN_FIELD` set, the upload sets that custom field to the link (`post_document`'s `custom_fields`, one request). Checks the field at startup.
- [x] Tested against the local manager, RustFS and Paperless 3.5.1 (`docs/testing.md`, case J).
- [ ] Backfill links for documents added before this.
- [ ] Deploy the manager (do by hand).

---

## Open questions

- Is one job one page, or one whole multi-page document? (`transform_many_to_one` already exists for the multi-page case.)
