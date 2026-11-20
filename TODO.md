# ScanManager TODO

_Last updated: 2026-11-20_

## Architecture (agreed)

```
                 ┌───────────── manager (config) ─────────────┐
                 │  Only MANAGER_URL is given to each node;   │
                 │  everything else is pulled from here.      │
                 └──────▲──────────────────────────▲──────────┘
                        │                          │
   client ── enqueue IngestJob ──► Redis (apalis) ──► worker × N ──► S3/R2 · Paperless
  (holds files) ◄──────── iroh: fetch / release ──────── (pulls, runs pipeline)
```

- **client**: holds the scanned files and puts `IngestJob` (metadata only) straight onto apalis/Redis.
- **worker × N**: pulls each file from the client over iroh, runs the pipeline, then tells the client to release (delete) it.
- **manager** (Cloudflare Worker): config service, authenticated per node.
- **Storage**: OpenDAL → S3/R2 (`fs://` for local dev). This store must be shared because each workflow step can run on a different worker.

Target pipeline: `fetch → orient+process → paperless → release → finish`

---

## Phase 0: Finish migration from `D:\apalis-test`

- [ ] `worker/Cargo.toml`: move `scanmanager-core` / `scanmanager-imgproc` from `[package]` to `[dependencies]`, remove the self-dependency `worker = { path = "../worker" }` and the duplicate `scanmanager-imgproc` line.
- [ ] Move `[profile.dev.package.backtrace]` to the root `Cargo.toml` (cargo ignores profiles in non-root packages).
- [ ] Verify the swapped rotation in `imgproc/src/orient.rs` (`Clockwise`→`rotate270`, `CounterClockwise`→`rotate90`) by running the samples in `worker/tmp/images/`.
- [ ] Delete `dummy/`, `worker/src/apalistests.rs`, orphan PNGs in `worker/tmp/temps/`, and unused imports.
- [ ] One git repo at `D:\scanmanager`: remove nested `.git` dirs and add a root `.gitignore` (`target/`, `tmp/`, `.env`, `.wrangler/`, `node_modules/`). Commit a baseline.
- [ ] Archive `D:\apalis-test`.

## Phase 1: Shared types in `core`

- [ ] Single `FileData` + `Payload` in `core`; remove the duplicate in `worker/src/workflows/filedata.rs` (keep `DynamicImage`/`Images` impls in worker or behind a feature).
- [ ] Add `IngestJob { client: NodeId/ticket, hash: blake3, name, size, mime }` to `core`.
- [ ] **Set an explicit apalis queue name.** apalis-redis 1.0 names the queue `std::any::type_name::<T>()` (`apalis-redis-1.0.0/src/lib.rs:112`), so if client and worker use different type paths, jobs go to different queues without any error.

## Phase 2: Storage on OpenDAL (S3/R2)

- [ ] `worker/Cargo.toml`: enable `services-s3` (+ `services-gcs` / `services-azblob` if wanted). Currently only `services-fs`.
- [ ] `storage.rs`: add `from_env_prefixed(prefix)` → reads `<PREFIX>_URI` + `<PREFIX>_OPT_*` (`from_vars` already takes any key/value source, so manager config can feed it later).
- [ ] `statics.rs`: build `APP_STORAGE` / `ARCHIVE_STORAGE` from env instead of hard-coded `fs` paths; add `RetryLayer`.
- [ ] `.env.example` with `APP_STORAGE_URI=fs://./tmp/temps`, `ARCHIVE_STORAGE_URI=fs://./tmp/archives`.
- [ ] Bucket lifecycle rule on the temp prefix (e.g. expire after 7 days) as a backstop for orphans.

## Phase 3: Pipeline correctness

- [ ] `process`: upload `images.archive` to `ARCHIVE_STORAGE` (existing TODO at `worker/src/workflows/process.rs:10`).
- [ ] Store the OCR output under a `.webp` key (it is currently written back under the original `.png` key).
- [ ] Fix the process → paperless data mismatch: `paperless` expects postcard `Images`, but `process` writes raw WebP. Plan: paperless reads raw bytes.
- [ ] Optionally merge `orient` + `process` into one step (avoids a storage round trip; was the old "up → down → up" TODO).
- [ ] Wire `paperless` into the workflow.
- [ ] `paperless`: check whether the file is already uploaded (checksum lookup) before uploading, so retries don't create duplicates.
- [ ] `finish`: delete intermediate files from `APP_STORAGE`.

## Phase 4: Multi-worker readiness

- [ ] Confirm and configure apalis-redis orphan/heartbeat re-enqueue for workers that die mid-task.
- [ ] Every step idempotent (at-least-once delivery).
- [ ] Each worker has its own iroh keypair, registered in manager.

## Phase 5: Manager = config service

- [ ] Replace generic `POST /handler` (random UUID keys) with named, scoped config: `PUT /config/:scope/:key`, scope = `worker` | `client` | `<node id>`.
- [ ] `GET /config` → merged JSON for the caller's role.
- [ ] **Auth (required):** with only the URL, anyone could fetch the Redis/S3/Paperless secrets. Plan: requests signed with the node's iroh key + allowlist of node IDs → role. Fallback: per-node bearer token.
- [ ] Secrets via Cloudflare secrets (referenced by name) or stored in the DO.
- [ ] Per-role Redis credentials: clients get a Redis ACL user restricted to apalis queue keys; TLS if Redis is exposed.
- [ ] Regenerate `manager/openapi.json` → `core` progenitor client.
- [ ] Commit the uncommitted manager work (wrangler.jsonc → wrangler.toml, chanfana, DO store).

## Phase 6: Config bootstrap in Rust

- [ ] `core::Config::fetch(manager_url)` using the generated client and signed requests.
- [ ] Cache the last good config on disk so a manager outage doesn't stop a configured node.
- [ ] Worker: replace `.env` / hard-coded values with fetched config (Redis URL, storage URIs, Paperless URL/key).

## Phase 7: iroh ingest

- [ ] Client binary: iroh endpoint + iroh-blobs store; add the file → get its hash → enqueue `IngestJob` directly into apalis.
- [ ] Client holds an iroh-blobs **tag** per pending file (keeps it from GC).
- [ ] Small custom protocol (e.g. ALPN `scanmanager/ack/1`) with `Release { hash }` → client drops the tag → blob is GC'd.
- [ ] Worker `fetch` step: dial client, download by hash into `APP_STORAGE` → `FileData`. Backoff + max attempts/deadline for offline clients.
- [ ] Worker `release` step: separate, retryable, idempotent; runs **only after the file is safely stored** (archive uploaded).
- [ ] Dedupe: hash as job identity, or `fetch` skips hashes it has already seen.
- [ ] Replace the hard-coded test in `worker/src/main.rs` with a real `work` entrypoint.

---

## Open questions

- Does manager also presign archive **reads** (S3/R2) for viewing later, or is it config-only?
- Does one job = one page, or one multi-page document (`transform_many_to_one` exists for that)?
