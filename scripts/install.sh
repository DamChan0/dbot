#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
bin=$HOME/.local/bin
config=${XDG_CONFIG_HOME:-$HOME/.config}
data=${XDG_DATA_HOME:-$HOME/.local/share}
state=${XDG_STATE_HOME:-$HOME/.local/state}
unit=$config/systemd/user/dbotd.service
icon=$data/icons/hicolor/128x128/apps/dbot.png
desktop=$data/applications/dbot.desktop
skills=("$HOME/.agents/skills/dbot" "$HOME/.claude/skills/dbot")
service=true gui=true uninstall=false purge=false
for arg; do
    case $arg in
        --no-service) service=false ;;
        --no-gui) gui=false ;;
        --uninstall) uninstall=true ;;
        --purge) purge=true ;;
        *) printf 'Usage: %s [--no-gui] [--no-service] [--uninstall [--purge]]\n' "$0" >&2; exit 2 ;;
    esac
done
if $purge && ! $uninstall; then
    echo '--purge requires --uninstall' >&2
    exit 2
fi

if $uninstall; then
    if $service && [[ -f $unit ]]; then
        systemctl --user disable --now dbotd.service
    fi
    rm -f -- "$bin/dbot" "$bin/dbotd" "$bin/dbot-gui" "$unit" "$icon" "$desktop"
    for link in "${skills[@]}"; do
        if [[ -L $link && $(readlink -- "$link") == "$repo/skill" ]]; then rm -- "$link"; fi
    done
    if $service; then systemctl --user daemon-reload; fi
    if $purge; then rm -rf -- "$config/dbot" "$data/dbot" "$state/dbot"; fi
    exit 0
fi

missing=()
command -v cargo >/dev/null || missing+=(cargo)
if $gui; then
    command -v pkg-config >/dev/null || missing+=(pkg-config)
    for module in vulkan xkbcommon xkbcommon-x11 wayland-client x11 xcb; do
        pkg-config --exists "$module" 2>/dev/null || missing+=("$module")
    done
fi
if ((${#missing[@]})); then
    printf 'Missing prerequisites: %s\n' "${missing[*]}" >&2
    cat >&2 <<'PACKAGES'
sudo apt install cargo build-essential pkg-config libvulkan-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libxcb1-dev
sudo dnf install cargo gcc pkgconf-pkg-config vulkan-loader-devel libxkbcommon-devel libxkbcommon-x11-devel wayland-devel libX11-devel libxcb-devel
sudo pacman -S --needed rust base-devel pkgconf vulkan-headers vulkan-icd-loader libxkbcommon libxkbcommon-x11 wayland libx11 libxcb
PACKAGES
    exit 1
fi

cd -- "$repo"
cargo build --release --locked
if $gui; then
    cargo build --release --locked -p dbot-gpui
fi
install -d -- "$bin"
install -m755 -- target/release/dbot target/release/dbotd "$bin/"
if $gui; then
    install -m755 -- target/release/dbot-gui "$bin/"
    install -Dm644 -- apps/dbot-gpui/dbot.png "$icon"
    install -d -- "$(dirname -- "$desktop")"
    cat > "$desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Dbot
Exec=dbot-gui
Icon=dbot
Categories=Development;
Terminal=false
DESKTOP
fi
for link in "${skills[@]}"; do
    [[ -d ${link%/*} ]] || continue
    if [[ -e $link && ! -L $link ]]; then
        printf 'Keeping existing non-symlink skill: %s\n' "$link" >&2
    else
        ln -sfnT -- "$repo/skill" "$link"
    fi
done

if $service; then
    service_path=$bin:/usr/local/bin:/usr/bin:/bin
    for agent in omp claude codex; do
        if location=$(command -v "$agent") && [[ $location == /* ]]; then
            dir=${location%/*}
            if [[ :$service_path: != *":$dir:"* ]]; then service_path+=:$dir; fi
        fi
    done
    # systemd expands percent specifiers; quote the Environment= assignment.
    service_path=${service_path//%/%%}
    service_path=${service_path//\\/\\\\}
    service_path=${service_path//\"/\\\"}
    install -d -- "$(dirname -- "$unit")"
    cat > "$unit" <<UNIT
[Unit]
Description=Dbot agent engine

[Service]
ExecStart=%h/.local/bin/dbotd
Environment="PATH=$service_path"
Restart=on-failure

[Install]
WantedBy=default.target
UNIT
    systemctl --user daemon-reload
    if systemctl --user is-active --quiet dbotd.service; then
        systemctl --user enable dbotd.service
        systemctl --user restart dbotd.service
    else
        systemctl --user enable --now dbotd.service
    fi
fi

socket=${XDG_RUNTIME_DIR:+$XDG_RUNTIME_DIR/dbot.sock}
printf 'Checklist:\n  Add %s to PATH if needed.\n  Run: dbot status\n  Socket: %s\n' "$bin" "${socket:-$state/dbot/dbot.sock}"
