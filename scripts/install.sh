#!/usr/bin/env bash
set -euo pipefail

if ((EUID == 0)); then
    printf '%s\n' 'Run without sudo as your regular user. The AppImage and chmod +x need no sudo.' >&2
    exit 1
fi

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
bin=$HOME/.local/bin
config=${XDG_CONFIG_HOME:-$HOME/.config}
data=${XDG_DATA_HOME:-$HOME/.local/share}
state=${XDG_STATE_HOME:-$HOME/.local/state}
unit=$config/systemd/user/dbotd.service
icon=$data/icons/hicolor/128x128/apps/dbot.png
desktop=$data/applications/dbot.desktop
service=true gui=false uninstall=false purge=false prebuilt= yes=false service_set=false gui_set=false
usage() {
    printf 'Usage: %s [--yes] [--gui] [--no-service] [--prebuilt DIR | --uninstall [--purge]]\n' "$0" >&2
    exit 2
}
while (($#)); do
    arg=$1
    shift
    case $arg in
        --no-service) service=false service_set=true ;;
        --gui) gui=true gui_set=true ;;
        --no-gui) gui=false gui_set=true ;; # compatibility no-op: the desktop app is opt-in
        --yes | -y) yes=true ;;
        --uninstall) uninstall=true ;;
        --purge) purge=true ;;
        --prebuilt)
            [[ $# -gt 0 && -n $1 && $1 != --* && -z $prebuilt ]] || usage
            prebuilt=$1
            shift
            ;;
        *) usage ;;
    esac
done
if $purge && ! $uninstall; then
    echo '--purge requires --uninstall' >&2
    exit 2
fi
if $uninstall && [[ -n $prebuilt ]]; then usage; fi

if $uninstall; then
    if $service && [[ -f $unit ]]; then
        systemctl --user disable --now dbotd.service
    fi
    if [[ -x $bin/dbot ]]; then
        "$bin/dbot" skill uninstall
    fi
    rm -f -- "$bin/dbot" "$bin/dbotd" "$bin/dbot-gui" "$unit" "$icon" "$desktop"
    if $service; then systemctl --user daemon-reload; fi
    if $purge; then rm -rf -- "$config/dbot" "$data/dbot" "$state/dbot"; fi
    exit 0
fi

# Ask what to install only on a terminal; --yes (or no terminal) takes every default.
ask() {
    local reply
    read -r -p "$1 [Y/n] " reply || reply=n
    [[ ${reply,,} != n* ]]
}
ask_no() {
    local reply
    read -r -p "$1 [y/N] " reply || reply=n
    [[ ${reply,,} == y* ]]
}
interactive=false
if ! $yes && [[ -t 0 && -t 1 ]]; then interactive=true; fi
if $interactive; then
    $service_set || ask 'Install and start the dbotd systemd user service?' || service=false
    $gui_set || if ask_no 'Install the desktop app (dbot-gui and its launcher entry)?'; then gui=true; fi
fi
skill_args=()
if ! $interactive; then skill_args=(--yes); fi

if [[ -n $prebuilt ]]; then
    binaries=$prebuilt/bin
    source_icon=$prebuilt/dbot.png
    required=("$binaries/dbot" "$binaries/dbotd")
    if $gui; then required+=("$binaries/dbot-gui"); fi
    for binary in "${required[@]}"; do
        if [[ ! -f $binary || ! -x $binary ]]; then
            printf 'Missing prebuilt executable: %s\n' "$binary" >&2
            exit 1
        fi
    done
    if $gui && [[ ! -f $source_icon || ! -r $source_icon ]]; then
        printf 'Missing prebuilt icon: %s\n' "$source_icon" >&2
        exit 1
    fi
else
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
    binaries=${CARGO_TARGET_DIR:-target}/release
    source_icon=apps/dbot-gpui/dbot.png
fi
install -d -- "$bin"
install -m755 -- "$binaries/dbot" "$binaries/dbotd" "$bin/"
if $gui; then
    install -m755 -- "$binaries/dbot-gui" "$bin/"
    install -Dm644 -- "$source_icon" "$icon"
    install -d -- "$(dirname -- "$desktop")"
    # The desktop launcher cannot assume the login shell's PATH.
    desktop_exec=${bin//\\/\\\\\\\\}
    desktop_exec=${desktop_exec//\"/\\\"}
    desktop_exec=${desktop_exec//\$/\\\$}
    desktop_exec=${desktop_exec//\`/\\\`}
    desktop_exec=${desktop_exec//%/%%}
    cat > "$desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Dbot
Exec="$desktop_exec/dbot-gui"
Icon=dbot
Categories=Development;
Terminal=false
DESKTOP
fi
"$bin/dbot" skill install "${skill_args[@]}"

if $service; then
    service_path=$bin:/usr/local/bin:/usr/bin:/bin
    for agent in omp claude codex hc; do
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
printf 'Checklist:\n  Add %s to PATH if needed.\n  Run: dbot skill status\n  Socket: %s\n' "$bin" "${socket:-$state/dbot/dbot.sock}"
if $service; then printf '  Run: systemctl --user is-active dbotd\n'; fi
