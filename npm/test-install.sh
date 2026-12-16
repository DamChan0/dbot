#!/usr/bin/env bash
# Run after scripts/build-tarball.sh. No GitHub or systemd; use a fresh HOME.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
export DBOT_RELEASE_DIR=$PWD/dist npm_config_offline=true npm_config_audit=false
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export npm_config_cache=$work/cache
unset GH_TOKEN GITHUB_TOKEN PI_CONFIG_DIR PI_CODING_AGENT_DIR CODEX_HOME CLAUDE_CONFIG_DIR
packed=$(npm pack --json --pack-destination "$work")
version=$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)
jq -e --arg version "$version" '.[0] | .version == $version and (.files | all(.path | test("^(target|dist|apps/dbot-gui)/") | not))' <<<"$packed" >/dev/null
package=file:$work/$(jq -r '.[0].filename' <<<"$packed")
export HOME="$work/user home" XDG_CONFIG_HOME=$work/config XDG_DATA_HOME=$work/data
export XDG_STATE_HOME=$work/state XDG_RUNTIME_DIR=$work/run HERDR_APP_HOME=$work/herdr-app
unset HERDR_CONFIG_PATH HERDR_SOCKET HERDR_SESSION
mkdir -p -- "$HOME/.agents" "$HOME/.claude" "$HOME/.omp/agent" "$HOME/.omp/profiles/review/agent" \
    "$HOME/.codex/skills" "$HOME/.pi/agent" "$HOME/.gemini" "$XDG_RUNTIME_DIR" "$HERDR_APP_HOME/mods"
npx --yes "$package" --no-service
bin=$HOME/.local/bin
for name in dbot dbotd; do test -x "$bin/$name"; done
test ! -e "$bin/dbot-gui"
test ! -e "$XDG_DATA_HOME/applications/dbot.desktop"
test ! -e "$XDG_DATA_HOME/icons/hicolor/128x128/apps/dbot.png"
"$bin/dbot" skill status --json | jq -ce '
    select(.payload == "installed" and (.targets | all(
        if .id == "cursor" then .status == "skipped" else .status == "installed" end)) and
        .integrations[1].status == "installed" and
        (.integrations[0].status == "installed" or .integrations[0].status == "skipped")) |
    {payload, targets: [.targets[] | {harness, entry, status}], integrations: [.integrations[] | {id, status}]}'
npx --yes "$package" --no-service --gui
for name in dbot dbotd dbot-gui; do test -x "$bin/$name"; done
for path in applications/dbot.desktop icons/hicolor/128x128/apps/dbot.png; do test -f "$XDG_DATA_HOME/$path"; done
npx --yes "$package" --no-service --uninstall
for name in dbot dbotd dbot-gui; do test ! -e "$bin/$name"; done
test ! -e "$XDG_DATA_HOME/applications/dbot.desktop"
test ! -e "$XDG_DATA_HOME/icons/hicolor/128x128/apps/dbot.png"
test ! -e "$XDG_DATA_HOME/dbot/skill"
test ! -e "$XDG_DATA_HOME/dbot/integrations"
for agent in .agents .claude .codex .pi/agent .gemini; do test ! -L "$HOME/$agent/skills/dbot"; done
for agent in .claude .omp/agent .omp/profiles/review/agent; do test ! -e "$HOME/$agent/commands/dbot.md"; done
test ! -e "$HOME/.cursor"
test ! -L "$HERDR_APP_HOME/mods/dbot"
printf '%s\n' 'npm prebuilt default (no GUI), --gui, and uninstall: OK'
