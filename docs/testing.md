# Testing against real services

`docker/compose.test.yml` starts everything a worker and client talk to,
except the manager:

| Service | Port (localhost) | What |
|---|---|---|
| Redis 7.4 | 56379 | The job queue |
| RustFS 1.0.7 | 59000 | S3-compatible storage. Bucket `scans` is **versioned** (deletes leave hidden versions, like Backblaze B2) and has the `tmp/` lifecycle rule from `docs/storage.md` |
| Paperless-ngx 3.5.1 | 58000 | User `admin`, password `scanmanager-test` |

MinIO would be the usual choice, but it no longer publishes images (even old
tags are gone from Docker Hub); RustFS speaks the same API.

## Start

```sh
docker compose -f docker/compose.test.yml up -d
# Paperless takes a minute or two on first start
curl -s -X POST -d "username=admin&password=scanmanager-test" \
  http://127.0.0.1:58000/api/token/          # -> {"token":"..."}

cd manager
npx wrangler dev --var TEST_S3_SECRET:scanmanager-test-secret \
                 --var TEST_PAPERLESS_TOKEN:<token>
```

The `--var`s stand in for Cloudflare secrets, so the secret references are
tested too. Use **release builds** (`cargo build --release`); image processing
in debug builds is too slow.

## Machines and settings

Register a client and one or more workers (`scanmanager-client id`,
`scanmanager-worker id`; see `manager/README.md`). **Each worker needs its own
`--state-dir`**: the key in it is the worker's iroh identity, and two
processes with one identity break each other's connections (a second process
on the same directory now refuses to start).

Worker settings (machine or `worker` scope):

```text
REDIS_URL                          redis://127.0.0.1:56379/0
APP_STORAGE_URI                    s3://scans/tmp?endpoint=http://127.0.0.1:59000&region=us-east-1
ARCHIVE_STORAGE_URI                s3://scans/archive?endpoint=http://127.0.0.1:59000&region=us-east-1
APP_STORAGE_OPT_ACCESS_KEY_ID      scanmanager-test        (same for ARCHIVE_)
APP_STORAGE_OPT_SECRET_ACCESS_KEY  {"secret":"TEST_S3_SECRET"}   (same for ARCHIVE_)
PAPERLESS_URL                      http://127.0.0.1:58000
PAPERLESS_API_KEY                  {"secret":"TEST_PAPERLESS_TOKEN"}
PAPERLESS_RAW_SCAN_FIELD           1   (after creating a URL custom field)
```

If a broader scope sets `*_STORAGE_OPT_ROOT` (e.g. a local folder from
earlier tests), override it with `/tmp` and `/archive`: an `_OPT_ROOT`
replaces the folder in the URI.

Client: `REDIS_URL` (optionally the limited login from `docs/redis.md`).

Test images: `ffmpeg -f lavfi -i "testsrc=size=1240x1754" -frames:v 1 page.jpg`
(vary the source, e.g. `life=...:seed=N`, to get different content).

Inspect the bucket:

```sh
aws() { docker run --rm --network scanmanager-test_default \
  -e AWS_ACCESS_KEY_ID=scanmanager-test -e AWS_SECRET_ACCESS_KEY=scanmanager-test-secret \
  -e AWS_DEFAULT_REGION=us-east-1 amazon/aws-cli:2.22.35 --endpoint-url http://s3:9000 "$@"; }
aws s3 ls s3://scans --recursive
aws s3api list-object-versions --bucket scans --prefix tmp/
```

## Test cases

Results from the last run (2026-12-01, Windows host, release builds).

| | Case | Expected | Result |
|---|---|---|---|
| A | One scan | Fetched, archived to `archive/`, document in Paperless titled after the file, released, `done/` | ✅ ~7 s, 6 of them Paperless |
| B | Six scans, two workers | All processed, steps spread over both workers (shared storage) | ✅ steps of one job ran on different workers |
| C | Worker killed right after the Paperless upload | Another worker resumes the wait via the `.paperless` marker; **one** document | ✅ "Already uploaded, resuming poll", 1 document |
| D | Wrong Paperless token | 401 is retried, file not in `failed/`; fixed token → done | ✅ |
| E | Paperless stopped | Retried; done once it is back | ✅ |
| F | Paperless fails to consume a document | Fatal (`AbortError`): `cargo test -p scanmanager-worker paperless -- --ignored` with `PAPERLESS_URL`/`PAPERLESS_API_KEY` set | ✅ |
| G | Different scan with an existing archive name | `<name>-<8 hex>.<ext>`, original untouched | ✅ `receipt-1-df3b0b45.avif` |
| H | Scan whose content was processed before | Only released (`ingest/<hash>.done` in S3) | ✅ |
| J | `PAPERLESS_RAW_SCAN_FIELD` set (2026-12-02) | Document has the manager link in the field; the link returns the archive bytes; wrong field ID or a non-URL/text field: the worker refuses to start; worker killed after the upload: same link, one document | ✅ |
| I | Deletes in a versioned bucket | `tmp/` keeps hidden versions until the lifecycle rule runs | ✅ 54 hidden versions after ~20 jobs |

Paperless 3.5.1 facts this relies on (checked against the running instance):
`post_document` returns the task ID as a JSON string; `/api/tasks/?task_id=`
is paginated (`results`), status in lower case; a failed consumption has
`status: "failure"` and `result_data.error_message`; an identical file is
accepted again as a new document (no duplicate check), so the worker's
`.paperless` marker is what prevents double uploads.

Still to do against the real thing: one run on a Backblaze B2 bucket
(`docs/storage.md`).

## Clean up

```sh
docker compose -f docker/compose.test.yml down -v
```
