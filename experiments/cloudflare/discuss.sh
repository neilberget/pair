#!/bin/sh
# Build, check the child sandbox, then run the synthetic discussion.
# Default to a local Worker. An operator file opts into a live trial.
set -eu
if [ "$(uname -s)" != Darwin ] || [ "$(uname -m)" != arm64 ] || [ "$#" -lt 1 ]; then
    echo 'On an Apple silicon Mac, supply the pilot binary and optionally --minutes N or --operator-file PATH.' >&2
    exit 1
fi
here=$(cd "$(dirname "$0")" && pwd -P)
pair=$1
shift
umask 077
base=$(mktemp -d /private/tmp/pair-discuss.XXXXXXXX)
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
cleanup() {
    rm -f "$base/probe" "$base/marker" "$base/discuss" "$work/probe-write"
    rmdir "$base" "$work"
}
trap cleanup EXIT
xcrun clang -Wall -Wextra -Werror "$here/discuss-probe.c" -o "$base/probe"
printf 'synthetic\n' > "$base/marker"
(
    cd "$work"
    env -i HOME="$work" TMPDIR="$work" /usr/bin/sandbox-exec \
        -D MODEL="$base/probe" -D WORK="$work" -f "$here/discuss.sb" \
        "$base/probe" "$base/marker"
)
xcrun swiftc -warnings-as-errors -parse-as-library -target arm64-apple-macosx26.0 \
    "$here/discuss.swift" -o "$base/discuss"
node "$here/discuss.mjs" "$pair" "$base/discuss" "$@"
