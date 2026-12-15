#!/usr/bin/env bash
# Build dist/Dbot-<version>-x86_64.AppImage from release binaries.
# Needs appimagetool on PATH (or APPIMAGETOOL=/path). Vulkan and xkbcommon stay system libraries.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
version=$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)
tool=${APPIMAGETOOL:-appimagetool}
[[ ${SKIP_BUILD:-0} == 1 ]] || cargo build --workspace --release --locked
SKIP_BUILD=1 scripts/build-tarball.sh
release=${CARGO_TARGET_DIR:-target}/release

app=target/appimage/Dbot.AppDir
rm -rf "$app"
mkdir -p "$app/usr/bin" "$app/usr/share/applications" "$app/usr/share/icons/hicolor/128x128/apps"
install -m755 "$release/dbot" "$release/dbotd" "$release/dbot-gui" "$app/usr/bin/"
install -m644 apps/dbot-gpui/dbot.png "$app/usr/share/icons/hicolor/128x128/apps/dbot.png"
cp "$app/usr/share/icons/hicolor/128x128/apps/dbot.png" "$app/dbot.png"
ln -s dbot.png "$app/.DirIcon"
cat >"$app/dbot.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Dbot
Comment=Personal AI work bot
Exec=dbot-gui
Icon=dbot
Categories=Development;
Terminal=false
EOF
cp "$app/dbot.desktop" "$app/usr/share/applications/"
# `Dbot.AppImage dbot …` / `… dbotd …` run the CLI or engine; no argument opens the GUI.
cat >"$app/AppRun" <<'EOF'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
case "$1" in
    dbot|dbotd) bin=$1; shift; exec "$here/usr/bin/$bin" "$@" ;;
    *) exec "$here/usr/bin/dbot-gui" "$@" ;;
esac
EOF
chmod +x "$app/AppRun"

mkdir -p dist
out=dist/Dbot-$version-x86_64.AppImage
ARCH=x86_64 "$tool" --no-appstream "$app" "$out"
(cd dist && sha256sum "$(basename "$out")" >"$(basename "$out").sha256")
echo "$out"
