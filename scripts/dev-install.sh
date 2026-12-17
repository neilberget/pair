#!/bin/sh
# For working on pair: build this checkout, install it, and link the skill so
# that edits to it are live. `pair setup` then leaves the links alone.
# Usage: scripts/dev-install.sh [FOLDER]   (default ~/bin)
set -eu
cd "$(dirname "$0")/.."
dest=${1:-$HOME/bin}

# Leave the preview relay in target/release. Only pair goes on PATH.
cargo build --release --locked --workspace --target-dir "$PWD/target"
mkdir -p "$dest"
# Copy beside the old one, then rename: a `pair listen` that is running keeps
# its own copy, and an old symlink is replaced rather than written through.
cp target/release/pair "$dest/.pair.new"
mv -f "$dest/.pair.new" "$dest/pair"

for skills in "$HOME/.agents/skills" "$HOME/.claude/skills"; do
  mkdir -p "$skills"
  [ -e "$skills/pair" ] || ln -s "$PWD/skill/pair" "$skills/pair"
done

echo "Installed $("$dest/pair" --version) in $dest"
