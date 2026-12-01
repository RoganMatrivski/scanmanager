#!/bin/sh
# Runs the program as PUID:PGID (default 10001:10001), like linuxserver.io
# images: the container starts as root, hands /data to that user and drops
# to it. Set PUID/PGID to the owner of the folders you mount (for the
# client: the scan folder), e.g. `stat -c '%u %g' ./scans` on the host.
#
# Started with `user:` set (not root), it just runs the program as that user.
set -eu

if [ "$(id -u)" != 0 ]; then
    exec "$@"
fi

uid=${PUID:-10001}
gid=${PGID:-10001}
case "$uid$gid" in
    *[!0-9]*) echo "PUID and PGID must be numbers (got PUID=$uid PGID=$gid)" >&2; exit 1 ;;
esac
if [ "$uid" = 0 ]; then
    echo "Refusing to run as root (PUID=0); use the owner of the mounted folders" >&2
    exit 1
fi

# Only walk /data when it's not already theirs (e.g. after changing PUID).
if [ "$(stat -c '%u:%g' "$SCANMANAGER_STATE_DIR")" != "$uid:$gid" ]; then
    chown -R "$uid:$gid" "$SCANMANAGER_STATE_DIR"
fi

# HOME of an arbitrary uid; nothing is stored there, but keep it writable.
export HOME="$SCANMANAGER_STATE_DIR"
exec setpriv --reuid="$uid" --regid="$gid" --clear-groups -- "$@"
