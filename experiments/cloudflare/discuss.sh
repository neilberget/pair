#!/bin/sh
# Build, check the child sandbox, then run the synthetic discussion.
# An operator file opts the fixed timer exercise into a live trial.
set -eu
if [ "$(uname -s)" != Darwin ] || [ "$(uname -m)" != arm64 ] || [ "$#" -lt 1 ]; then
    echo 'Usage on Apple silicon: discuss.sh PAIR [--review | --check-review | [--minutes N] [--operator-file PATH]]' >&2
    exit 1
fi
here=$(cd "$(dirname "$0")" && pwd -P)
pair=$1
shift
for arg in "$@"; do
    if { [ "$arg" = --review ] || [ "$arg" = --check-review ]; } && [ "$#" -ne 1 ]; then
        echo 'Use the review option alone for a local trial with made-up text.' >&2
        exit 1
    fi
done
umask 077
base=$(mktemp -d /private/tmp/pair-discuss.XXXXXXXX)
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
cleanup() {
    rm -f "$base/probe" "$base/marker" "$base/discuss" "$base/review" "$base/check" "$work/probe-write"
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
build_helper() {
    xcrun swiftc -warnings-as-errors -parse-as-library -target arm64-apple-macosx26.0 "$@"
}
build_helper "$here/discuss.swift" -o "$base/discuss"
if [ "${1-}" = --review ] || [ "${1-}" = --check-review ]; then
    build_helper "$here/review.swift" -o "$base/review"
    if [ "$1" = --check-review ]; then
        build_helper -D REVIEW_TEST "$here/review.swift" "$here/review.test.swift" -o "$base/check"
        "$base/check" "$base/review"
        node "$here/local-review.mjs" "$pair" "$base/discuss"
        exit 0
    fi
    echo 'Local trial on this Mac. Play both sides with made-up text. Use Stop to cancel.'
fi
node "$here/discuss.mjs" "$pair" "$base/discuss" "$@"
