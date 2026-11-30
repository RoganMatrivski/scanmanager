# Redis logins

Workers and clients share one apalis queue named `scanmanager`
(`core::QUEUE`). They should not share a login:

- **Workers** run the whole queue (fetch, lease, heartbeat, retry), so they
  need full access to the `scanmanager:*` keys.
- **Clients** only add jobs. They run on machines outside your control and
  reach Redis over the internet, so they get a login that can do nothing else.

Hand each role its own `REDIS_URL` through the manager (`worker` and `client`
scopes, stored as Cloudflare secrets). See `manager/README.md`.

## Client login (enqueue only)

Needs Redis 7 or later (ACL selectors). Run once as an admin:

```text
ACL SETUSER scanmanager-client reset on >CHANGE-ME
  -@all +ping +hello +auth +select +client|setinfo +client|setname
  +eval +evalsha +script|load +script|exists ~scanmanager:*
  (+hsetnx %W~scanmanager:data)
  (+rpush %W~scanmanager:active)
  (+del +lpush %W~scanmanager:signal)
  (+hmset %W~scanmanager:meta:*)
  (+zadd %W~scanmanager:scheduled)
  (+setnx +expire %W~scanmanager:idempotency:*)
  (+publish &tasks:scanmanager:*)
  (+sismember %R~scanmanager:dead)
  (+hget %R~scanmanager:meta:*)
```

(Put it on one line in `redis-cli`, and add it to your `aclfile` or run
`ACL SAVE` so it survives a restart.)

apalis adds jobs with a Lua script (`batch_push.lua`), so the login may run
scripts, but every command inside a script is checked against the ACL too.
Each selector ties one write command to the one key it is meant for. These
are exactly the commands and keys `batch_push.lua` uses.

The last two selectors are read-only and let the client follow its own jobs
(`core::ingest::task_state`): `SISMEMBER` on the dead set and `HGET` on a
task's metadata (`status`, and `result`, which names the next step's task).
The client can only ask about task IDs it already knows; it can't list them.

Tested on Redis 7 with the real client logged in as `scanmanager-client`:

| Action as `scanmanager-client`                 | Result  |
|------------------------------------------------|---------|
| Enqueue jobs                                   | works   |
| Check a job it queued (`HGET meta:<id> status`, `SISMEMBER dead <id>`) | works |
| Read job data (`HGET`/`HGETALL scanmanager:data`) | NOPERM |
| List or browse (`HGETALL` meta, `SMEMBERS` dead, `LRANGE` active, `SISMEMBER` done) | NOPERM |
| Take or delete jobs (`LPOP`/`DEL scanmanager:active`) | NOPERM |
| Any other key (`GET`, `SET`), `FLUSHDB`, `CONFIG` | NOPERM |
| The same through `EVAL`                        | ACL failure in script |

What it can still do: add junk jobs, read the status and result of a job whose
ID it knows (the result holds the job's file name and hash), and overwrite the
metadata hash of such a job. Job IDs are ULIDs it can't read back, so the second is
hard to aim. Workers must treat job contents as untrusted input either way.

If apalis-redis is upgraded, check `lua/batch_push.lua` for new commands or
keys, and `core/src/ingest.rs` (`task_state`) for the keys it reads, and update
this ACL.

## Worker login

```text
ACL SETUSER scanmanager-worker reset on >CHANGE-ME
  +@all -@admin -@dangerous +info +client|setinfo +client|setname
  ~scanmanager:* ~core:apalis:* &*
```

`core:apalis:queues:list` is a cross-queue index apalis updates when a worker
registers. `+@all -@admin -@dangerous` keeps `FLUSHALL`, `CONFIG`, `DEBUG`
and the like out.

Tested on Redis 7: a worker with this login fetched a job, leased it,
reported a failure, rescheduled the retry and sent heartbeats, with no ACL
denials.

## TLS

Use TLS whenever Redis is reachable from outside your network: start Redis
with `--tls-port` (or put it behind a TLS proxy) and use a `rediss://` URL:

```text
rediss://scanmanager-client:<password>@redis.example.com:6380/0
```

The server certificate is checked against the system trust store. To trust a
private CA, point `SSL_CERT_FILE` at its PEM file. There is no option to skip
verification.

An untrusted certificate shows up as a connection timeout, because the
connection manager keeps retrying.
