#!/bin/sh
# Makes an image for virtual machines with the same files as one for containers, unless
# an earlier test did, and prints its name. All tests outside of the worker share them.
# The name also says how images were made, so another version of this project makes its own.
set -eu
top=$(cd "$(dirname "$0")/../../../.." && pwd)
target=$top/target
state=$target/qemu-sessions
made=$(cat "$top/crates/worker/src/qemu/image.rs" "$top/crates/helper/src/boot.rs" | cksum | cut -d " " -f 1)
name=test-$(docker image inspect -f '{{.Id}}' "$1" | cut -d : -f 2 | cut -c 1-12)-$made
mkdir -p "$state" "$target/downloads"
exec 9>"$state/lock"
flock 9
if ! [ -d "$state/qemu/images/$name" ]; then
  container=$(docker create "$1" true)
  docker export "$container" | gzip -1 >"$state/files.tar.gz"
  docker rm "$container" >/dev/null
  SWARM_TEST_DOWNLOADS=$target/downloads "$target/debug/swarm-worker" --state-dir "$state" prepare-image \
    --name "$name" --files "$state/files.tar.gz" --disk-gb 2 >&2
  rm "$state/files.tar.gz"
fi
echo "$name"
