#!/bin/sh
# Fixes the ownership of the model volume, then runs the server as the stt user.
set -eu

models=${HF_HOME:-/models}

# `docker run --user` already picked a user, so there is nothing to drop.
if [ "$(id -u)" != 0 ]; then
  exec "$@"
fi

find "$models" ! -user stt -exec chown -h stt:stt {} + ||
  echo "[sidecar] Could not change the owner of $models. Model downloads may fail." >&2

export HOME=/app
exec setpriv --reuid=stt --regid=stt --init-groups --no-new-privs "$@"
