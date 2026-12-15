#!/usr/bin/env bash
# Build the binary archive and SHA-256 file consumed by the npm installer.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
if [[ $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
    printf 'The binary tarball must be built on Linux x86_64.\n' >&2
    exit 1
fi
version=$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)
[[ ${SKIP_BUILD:-0} == 1 ]] || cargo build --workspace --release --locked
release=${CARGO_TARGET_DIR:-target}/release
staging=$(mktemp -d)
trap 'rm -f -- "$staging/bin/dbot" "$staging/bin/dbotd" "$staging/bin/dbot-gui" "$staging/dbot.png"; rmdir -- "$staging/bin" "$staging"' EXIT
install -d -- "$staging/bin" dist
install -m755 -- "$release/dbot" "$release/dbotd" "$release/dbot-gui" "$staging/bin/"
install -m644 -- apps/dbot-gpui/dbot.png "$staging/dbot.png"
name=dbot-$version-linux-x64.tar.gz
tar -czf "dist/$name" --numeric-owner --owner=0 --group=0 --mtime=@0 -C "$staging" bin/dbot bin/dbotd bin/dbot-gui dbot.png
(cd dist && sha256sum "$name" >"$name.sha256")
printf '%s\n' "dist/$name"
