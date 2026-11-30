# ScanManager TODO

_Last updated: 2026-11-30_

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
   client ── job ticket ──► Redis queue ──► worker(s) ──► S3/R2 + Paperless
  (has the files) ◄──── iroh: "send me the file" / "you can delete it" ────
```

Files are kept in shared storage (S3/R2 in production, a local folder while developing). It has to be shared because one step of a job might run on worker A and the next step on worker B.

Each job goes through these steps:

1. **fetch**: download the file from the client
2. **orient + process**: straighten the image and run OCR
3. **paperless**: upload it to Paperless
4. **release**: tell the client it can delete its copy
5. **finish**: clean up temporary files

---

## Phase 0: Finish moving the code over from `D:\apalis-test`

- [ ] Fix `worker/Cargo.toml`. Some dependencies sit in the wrong section, the crate lists itself as a dependency, and `scanmanager-imgproc` appears twice.
- [ ] Move the `[profile.dev.package.backtrace]` setting to the root `Cargo.toml`. Cargo ignores it where it is now.
- [ ] Check that image rotation is the right way round. The clockwise and counter-clockwise cases in `imgproc/src/orient.rs` look swapped. Try it on the sample images in `worker/tmp/images/`.
- [ ] Delete leftovers: `dummy/`, `worker/src/apalistests.rs`, stray PNGs in `worker/tmp/temps/`, and unused imports.
- [ ] Make `D:\scanmanager` a single git repo: remove the nested `.git` folders, add a `.gitignore` (`target/`, `tmp/`, `.env`, `.wrangler/`, `node_modules/`), and commit.
- [ ] Archive `D:\apalis-test`.

## Phase 1: Put shared data types in `core`

- [ ] Keep one copy of `FileData` and `Payload` in `core` and delete the duplicate in `worker/src/workflows/filedata.rs`. The image-specific helpers can stay in the worker.
- [ ] Add an `IngestJob` type to `core`: the job ticket (which client has the file, its hash, name, size, file type).
- [ ] **Give the queue a fixed name.** Right now apalis names the queue after the Rust type's full path. If the client and worker ever refer to the type by different paths, they end up on different queues, and nothing reports an error. Jobs just never get picked up.

## Phase 2: Real storage (S3/R2)

- [ ] Turn on S3 support in `worker/Cargo.toml`. Only local-folder storage is enabled now.
- [ ] In `storage.rs`, let storage be configured with settings like `APP_STORAGE_URI=...` instead of in code.
- [ ] In `statics.rs`, read storage locations from those settings instead of hard-coded folders, and retry automatically on failure.
- [ ] Add a `.env.example` showing the local-dev defaults.
- [ ] Have the bucket auto-delete temp files after about 7 days, in case cleanup ever fails.

## Phase 3: Make the pipeline actually correct

- [ ] `process` should upload the archive copy to archive storage. There's a TODO for this at `worker/src/workflows/process.rs:10`.
- [ ] Save the OCR output as `.webp`. It currently overwrites the original `.png` file name.
- [ ] Fix the format mismatch: `process` writes a plain WebP file, but `paperless` expects a different (postcard) format. Plan: `paperless` reads the plain bytes.
- [ ] Maybe combine `orient` and `process` into one step so the image isn't uploaded and downloaded again in between.
- [ ] Hook the `paperless` step into the pipeline. It isn't connected yet.
- [ ] Before uploading, `paperless` should check whether the document is already there, so a retry doesn't create duplicates.
- [ ] `finish` should delete the temporary files.

## Phase 4: Running several workers safely

- [ ] If a worker crashes mid-job, make sure the job is put back on the queue. Check that apalis does this and set it up.
- [ ] Every step must be safe to run twice. With several workers a job can run more than once, so a repeat must do no harm.
- [ ] Give each worker its own identity (iroh key) and register it with the manager.

## Phase 5: Turn the manager into a proper settings server

- [ ] Replace the generic `POST /handler` (which stores things under random IDs) with named settings: `PUT /config/:scope/:key`, where scope is `worker`, `client`, or a specific machine.
- [ ] `GET /config` returns all the settings that apply to whoever is asking.
- [ ] **Add authentication (must have).** Without it, anyone who knows the URL can read the Redis, S3 and Paperless passwords. Plan: each machine signs its requests with its iroh key, and the manager keeps a list of allowed machines and their roles. Fallback: a per-machine token.
- [ ] Store secrets in Cloudflare secrets, or in the manager's own storage.
- [ ] Give clients a limited Redis login that can only touch the job queue. Use TLS if Redis is reachable from outside.
- [ ] Regenerate `manager/openapi.json` and the Rust client in `core` from it.
- [ ] Commit the manager changes that are still uncommitted (wrangler config switch, chanfana, storage).

## Phase 6: Load settings from the manager (Rust side)

- [ ] Add `core::Config::fetch(manager_url)` to download settings using the signed requests from Phase 5.
- [ ] Save the last working settings to disk, so a machine keeps working if the manager is down.
- [ ] Have the worker use these settings instead of `.env` and hard-coded values.

## Phase 7: Getting files from the client (iroh)

- [ ] Build the client program. When it sees a new scan, it adds the file to its local iroh store, gets the file's hash, and puts a job ticket on the queue.
- [ ] The client marks each waiting file as "keep" so it isn't cleaned up before a worker has fetched it.
- [ ] Add a small "you can delete it now" message that workers send to the client. The client then drops the "keep" mark and the file is cleaned up.
- [ ] Worker `fetch` step: connect to the client and download the file by its hash. If the client is offline, retry with increasing waits, and give up after a limit.
- [ ] Worker `release` step: send "you can delete it". It must run **only after the file is safely stored**, and must be retryable and harmless if repeated.
- [ ] Don't process the same file twice. Either use the hash as the job ID, or have `fetch` skip hashes it has already seen.
- [ ] Replace the hard-coded test in `worker/src/main.rs` with a real start command.

---

## Open questions

- Should the manager also hand out temporary links to view archived files later, or should it only serve settings?
- Is one job one page, or one whole multi-page document? (`transform_many_to_one` already exists for the multi-page case.)
