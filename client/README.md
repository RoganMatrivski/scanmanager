# scanmanager-client

Runs on the machine the scanner saves to. It watches a folder, queues a job
for every new scan, hands the file to whichever worker picks the job up (over
iroh), and moves the file to `done/` once the worker has stored it.

```text
scanner ──► /scans/page.jpg
              │  client: copy into its blob store, queue a job ticket
              ▼
           Redis queue ──► worker: fetch (iroh) → prepare → paperless → release
              ▲                                                         │
              └──────────── client: move page.jpg to /scans/done/ ◄─────┘
```

## Setup

For the whole system (manager, Redis, storage, Paperless), see
[`docs/setup.md`](../docs/setup.md).

1. Print the machine ID and register it with the manager as a `client`:

   ```sh
   scanmanager-client id
   # PUT /nodes/<id> {"role":"client"}   (see manager/README.md)
   ```

2. Give clients their Redis login in the manager, ideally the enqueue-only
   one from [`docs/redis.md`](../docs/redis.md):

   ```text
   PUT /config/client/REDIS_URL {"secret":"CLIENT_REDIS_URL"}
   ```

3. Run it:

   ```sh
   MANAGER_URL=https://... scanmanager-client run --watch-dir /path/to/scans
   ```

In Docker, use the `client` target of [`docker/Dockerfile`](../docker/Dockerfile)
and [`docker/compose.example.yml`](../docker/compose.example.yml); the folder
is mounted at `/scans` and the state at `/data`.

No ports need opening. Workers reach the client by its ID through iroh's
public relays (direct connections are used when the network allows).

## Options

| Flag / env | Default | Meaning |
|---|---|---|
| `--watch-dir` / `WATCH_DIR` | required (`/scans` in Docker) | Folder the scanner saves into |
| `--done-dir` / `DONE_DIR` | `<watch dir>/done` | Where files go once stored |
| `--failed-dir` / `FAILED_DIR` | `<watch dir>/failed` | Where files go when they can't be processed (or after `MAX_ROUNDS`) |
| `--poll` / `WATCH_POLL` | off | Poll instead of file system events; needed on Docker Desktop bind mounts and SMB/NFS shares |
| `--settle-secs` / `SETTLE_SECS` | 3 | A file is taken once it hasn't changed for this long |
| `--check-every-secs` / `CHECK_EVERY_SECS` | 60 | How often queued jobs are checked |
| `--retry-base-secs` / `RETRY_BASE_SECS` | 300 | Wait before re-queueing a dead job; doubles each time (max 6 h) |
| `--max-rounds` / `MAX_ROUNDS` | 0 (forever) | Dead jobs before a file goes to `failed/`; 0 = keep retrying |
| `--state-dir` / `SCANMANAGER_STATE_DIR` | `<local data dir>/scanmanager/client` (`/data` in Docker) | Key, saved settings, blob store, job list |
| `--manager-url` / `MANAGER_URL` | — | Without it, settings come from the environment (development) |
| `--manager-token` / `MANAGER_TOKEN` | — | Use a machine token instead of the key |

## What it picks up

Only files directly in the watch folder (not subfolders) with an image
extension the worker can read: jpg, jpeg, png, tif, tiff, webp, bmp. Hidden
files (`.`/`~` prefix) and partial files (`.tmp`, `.part`) are skipped.
One file is one job. Two files with the same content are one job; both go to
`done/` together.

## When things go wrong

The worker sorts failures into two kinds:

- **Fatal: retrying can't fix it.** The image can't be decoded or processed,
  Paperless rejects or fails to consume the document, or the job ticket is
  malformed. The worker ends the job at once (apalis `AbortError`, status
  `Killed`, no retries), and the client moves the file to `failed/` at its
  next check. The reason is in the worker log.
- **Everything else: might fix itself.** The client is offline, storage or
  Redis has a hiccup, Paperless is down or busy (5xx, 401/403/404/408/429),
  a timeout. apalis retries the job 25 times (about 10 minutes); if it still
  fails, the job dies. The client notices (it checks its jobs every minute),
  waits, and queues the file again: 5 min, then 10, 20, … up to 6 h between
  tries, **forever** by default. Set `MAX_ROUNDS` to give up after that many
  dead jobs instead.

Cases:

- **Client offline when a worker tries to fetch.** Not fatal: queued again
  once the client is back (within its retry wait).
- **Client offline when the worker releases.** The worker has already stored
  everything and left a marker (`ingest/<hash>.done` in its temp storage).
  When the client queues the file again, the worker sees the marker and only
  releases it: nothing is archived or uploaded twice.
- **Restart.** Files waiting in the blob store and their jobs are picked up
  again; files that arrived while it was down are found by a full folder scan.

The waiting files are kept in an iroh-blobs store in the state directory,
one tag per file (`pending/<file name>`). After release the tag is removed and
the stored copy is garbage-collected within a minute.
