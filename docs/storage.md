# Storage

Workers use two stores, both through [OpenDAL](https://opendal.apache.org/):

| Store | Holds | Notes |
|---|---|---|
| `APP_STORAGE` | Files between pipeline steps, plus small marker files (`<key>.paperless`, `ingest/<hash>.done`) | Must be **shared by every worker**: each step of a job can run on a different worker |
| `ARCHIVE_STORAGE` | Long-term archive copies (TIFF/AVIF), named after the original file | Never overwritten: a different file with the same name gets `<name>-<8 hex>.<ext>` |

Each is set with `<PREFIX>_URI`, plus `<PREFIX>_OPT_<NAME>` for options
(usually credentials), normally through the manager (`worker` scope, secrets
for the keys). The URI scheme picks the backend; for any S3-compatible
service use `s3://`:

```text
s3://<bucket>/<folder>?endpoint=<service URL>&region=<region>
```

A local folder (`fs:///` + `_OPT_ROOT`) is fine for development or a single
worker.

## Backblaze B2 (S3-compatible API)

Create a bucket and an **application key restricted to that bucket** with read
and write access. The key ID is the access key, the application key the
secret.

```text
APP_STORAGE_URI=s3://<bucket>/tmp?endpoint=https://s3.<region>.backblazeb2.com&region=<region>
APP_STORAGE_OPT_ACCESS_KEY_ID      -> {"secret": "B2_KEY_ID"}
APP_STORAGE_OPT_SECRET_ACCESS_KEY  -> {"secret": "B2_APPLICATION_KEY"}
ARCHIVE_STORAGE_URI=s3://<bucket>/archive?endpoint=https://s3.<region>.backblazeb2.com&region=<region>
ARCHIVE_STORAGE_OPT_ACCESS_KEY_ID      -> {"secret": "B2_KEY_ID"}
ARCHIVE_STORAGE_OPT_SECRET_ACCESS_KEY  -> {"secret": "B2_APPLICATION_KEY"}
```

`<region>` is shown on the bucket page (e.g. `us-west-004`).

### Deleted files keep using space

B2 keeps every version of a file by default. A delete through the S3 API
only **hides** the file; the data stays (and is billed) until a lifecycle
rule removes it. Every job creates and deletes temp files in `tmp/`, so
without a rule `tmp/` grows forever.

Add a lifecycle rule for `tmp/` that also removes leftovers (from jobs that
never finished) after 7 days:

- **Web console** (bucket → Lifecycle Settings → custom rule):
  file path `tmp/`, days till hide **7**, days till delete **1**.
- **S3 API** (e.g. `aws s3api put-bucket-lifecycle-configuration
  --endpoint-url https://s3.<region>.backblazeb2.com --bucket <bucket>
  --lifecycle-configuration file://lifecycle.json`):

  ```json
  {
    "Rules": [
      {
        "ID": "scanmanager-tmp",
        "Status": "Enabled",
        "Filter": { "Prefix": "tmp/" },
        "Expiration": { "Days": 7 },
        "NoncurrentVersionExpiration": { "NoncurrentDays": 1 }
      }
    ]
  }
  ```

  B2 maps `Expiration` to "hide" and `NoncurrentVersionExpiration` to
  "delete".

`archive/` needs no rule: workers never overwrite or delete archive files.

Side effect of the 7-day rule: the `ingest/<hash>.done` markers (which stop a
re-queued file from being processed twice, see `client/README.md`) last at
most 7 days. That is far longer than any retry window.

## Other S3-compatible services

The same `s3://` form works for AWS S3, MinIO, Cloudflare R2, Wasabi and
others; only `endpoint` and `region` change. Check how the service handles
deletes (versions) and set a rule like the one above for `tmp/`.

OpenDAL also has native backends for GCS (`gcs://`), Azure Blob (`azblob://`)
and B2's own API (`b2://`); see `worker/src/storage.rs`.
