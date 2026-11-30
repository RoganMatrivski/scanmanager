# ScanManager TODO

_Last updated: 2026-11-20 (Phases 0–4 done)_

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

Current pipeline: `prepare → paperless → finish`. Target: `fetch → prepare → paperless → release → finish`

---

## Phase 0: Finish migration from `D:\apalis-test` ✅

- [x] `worker/Cargo.toml`: dependencies fixed (core/imgproc in `[dependencies]`, self-dependency removed); profile moved to the root `Cargo.toml`.
- [x] Swapped rotation in `imgproc/src/orient.rs` verified correct (12/12 rotated samples upright).
- [x] Deleted `dummy/`, `apalistests.rs`, `ingest.rs` stub, orphan temp PNGs.
- [x] One root git repo + `.gitignore`; baseline commit.
- [x] `imgproc` now enables serde `derive` itself (it only compiled through feature unification before).
- [ ] Archive `D:\apalis-test` (manual).

## Phase 1: Shared queue config in `core` ✅

- [x] `core::QUEUE` + `core::redis_config()`: explicit queue name, so type paths no longer matter.
- [x] Duplicate `core/src/filedata.rs` removed; worker's `FileData` is the only one.
- [ ] `IngestJob` type in `core` (Phase 7).

## Phase 2: Storage on OpenDAL ✅

- [x] opendal `services-s3/gcs/azblob/b2/memory/fs` enabled.
- [x] `Storage::from_env_prefixed(prefix)` reads `<PREFIX>_URI` + `<PREFIX>_OPT_*`.
- [x] `APP_STORAGE` / `ARCHIVE_STORAGE` built from env, with `RetryLayer`.
- [x] `worker/.env.example`.
- [ ] Test against a real S3/R2 bucket.
- [ ] Bucket lifecycle rule on the temp prefix (bucket setting, manual).

## Phase 3: Pipeline correctness ✅

Pipeline is now `prepare → paperless → finish`.
- [x] `prepare` = orient + classify + encode in one step (no storage round trip).
- [x] Archive copy written to `ARCHIVE_STORAGE` as `<original stem>.<ext>`. An identical existing copy is reused; a different file gets `<stem>-<8 hex>.<ext>`.
- [x] OCR copy keeps the original name (`<stem>.webp`), used as the Paperless upload filename.
- [x] `FileData.name` carries the original file name; temp keys stay UUID-based.
- [x] `paperless` wired in: skipped with a warning when `PAPERLESS_URL` is unset; polls `/api/tasks/?task_id=` (v9 list and v10 paginated shapes).
- [x] Paperless retries can't duplicate: a `<key>.paperless` marker stores the task ID (Paperless ≥3 accepts duplicates by default, and its checksum format varies by version, so no checksum lookup).
- [x] `finish` deletes the working file and marker.
- [ ] Test `paperless` against a real Paperless instance.

## Phase 4: Multi-worker readiness ✅

- [x] `batch_size(1)`: the default 10 let one worker grab the whole backlog (verified: 8/0 before, 9/5 after).
- [x] Heartbeat 10s × 3 missed: a killed worker's tasks were re-queued and finished by another worker (verified 7/7).
- [x] Unique worker names (`scanmanager-worker-<host>-<random>`, or `--name`).
- [x] `worker work` / `worker enqueue <paths>` subcommands replace the hard-coded test.
- [ ] Each worker gets its own iroh keypair registered in manager (Phase 5/7).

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

---

## Open questions

- Does manager also presign archive **reads** (S3/R2) for viewing later, or is it config-only?
- Does one job = one page, or one multi-page document (`transform_many_to_one` exists for that)?
