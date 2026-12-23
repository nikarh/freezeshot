#!/bin/sh
# Runs a script of this folder in its container with podman or docker (CONTAINER_ENGINE picks one):
#   tests/e2e/container.sh run.py [case ...]
#   tests/e2e/container.sh bench.py
#   tests/e2e/container.sh demo/record.py [scene ...]
# What the last two make is put into out/ of the repository
set -e
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
ENGINE=${CONTAINER_ENGINE:-$(command -v podman || command -v docker)}
SCRIPT=$1
shift
case $SCRIPT in run.py) TARGET=tests ;; *) TARGET=bench ;; esac
$ENGINE build -q -t "freezeshot-$TARGET" --target "$TARGET" -f "$ROOT/tests/e2e/Containerfile" "$ROOT/tests/e2e" > /dev/null
OPTS=
case $(basename "$ENGINE") in podman) OPTS="--userns=keep-id" ;; esac
# With a GPU the frame stays in its memory, without one (CI, or NO_GPU=1) it goes through shared memory
[ -n "$NO_GPU" ] || for dev in /dev/dri/renderD* /dev/udmabuf; do [ -w "$dev" ] && OPTS="$OPTS --device $dev"; done
mkdir -p "$ROOT/out"
exec $ENGINE run --rm --init $OPTS --shm-size=2g -v "$ROOT:/src:ro" -v "$ROOT/out:/out" \
    "freezeshot-$TARGET" python3 -B "/src/tests/e2e/$SCRIPT" "$@"
