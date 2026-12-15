#!/usr/bin/env bash
set -euo pipefail

# The default run isolates a fake daemon and uses software Vulkan on Xvfb.
case ${1:-} in
    '') exec xvfb-run -a "$0" --private-display ;;
    --gpui) target=gpui ;;
    --private-display) target=private ;;
    *) printf 'Usage: %s [--gpui]\n' "$0" >&2; exit 2 ;;
esac
bin=${DBOT_BIN:-$HOME/.local/bin}
if [[ $target == gpui ]]; then
    bin=${DBOT_BIN:-$(dirname -- "$(realpath -- "$0")")/../target/release}
fi
export PATH="$bin:$PATH" GDK_BACKEND=x11
unset WAYLAND_DISPLAY
if [[ $target == private && -z ${VK_DRIVER_FILES:-} && -z ${VK_ICD_FILENAMES:-} ]]; then
    for icd in /usr/share/vulkan/icd.d/lvp_icd*.json; do
        if [[ -r $icd ]]; then export VK_DRIVER_FILES=$icd; break; fi
    done
fi
root=$(mktemp -d)
pids=() ids=()
cleanup() {
    # Cleanup must not auto-start a replacement daemon if the tested one died.
    if ((${#ids[@]})); then
        python3 - "$XDG_RUNTIME_DIR/dbot.sock" "${ids[@]}" <<'PY' || :
import json
import socket
import sys

for mission in sys.argv[2:]:
    try:
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(5)
            conn.connect(sys.argv[1])
            conn.sendall((json.dumps({"op": "cancel", "mission": int(mission)}) + "\n").encode())
            conn.recv(4096)
    except OSError:
        break
PY
    fi
    if ((${#pids[@]})); then kill "${pids[@]}" 2>/dev/null || :; wait || :; fi
    rm -rf -- "$root"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

measure() {
    python3 - "$@" <<'PY'
import atexit
import ctypes as c
import os
from pathlib import Path
import sys
import time


def stat(pid):
    fields = (Path('/proc') / str(pid) / 'stat').read_text().rsplit(')', 1)[1].split()
    return int(fields[1]), int(fields[11]) + int(fields[12])


def snapshot(pid, tree):
    result = {pid: stat(pid)[1]}
    if tree:
        children = []
        for proc in Path('/proc').iterdir():
            if proc.name.isdecimal():
                try:
                    children.append((int(proc.name), *stat(proc.name)))
                except (FileNotFoundError, ProcessLookupError, PermissionError):
                    pass
        while True:
            added = {child: ticks for child, parent, ticks in children if parent in result and child not in result}
            if not added:
                break
            result.update(added)
    return result


def memory(pids, key):
    total = 0
    for pid in pids:
        for line in Path(f'/proc/{pid}/smaps_rollup').read_text().splitlines():
            if line.startswith(key + ':'):
                total += int(line.split()[1])
                break
    return total


mode, seconds, *values = sys.argv[1:]
seconds = int(seconds)
pid, *extra = map(int, values)
tree = mode.startswith(('gui-', 'gpui-'))
if tree:
    x11 = c.CDLL('libX11.so.6')
    x11.XOpenDisplay.restype = c.c_void_p
    x11.XGetInputFocus.argtypes = [c.c_void_p, c.POINTER(c.c_ulong), c.POINTER(c.c_int)]
    x11.XSetInputFocus.argtypes = [c.c_void_p, c.c_ulong, c.c_int, c.c_ulong]
    x11.XSync.argtypes = [c.c_void_p, c.c_int]
    display = x11.XOpenDisplay(None)
    if not display:
        sys.exit('Cannot open X display')
    previous, revert = c.c_ulong(), c.c_int()
    x11.XGetInputFocus(display, c.byref(previous), c.byref(revert))
    focused = mode.endswith('-focused')
    focus = extra[0] if focused else (previous.value if previous.value != extra[0] else 1)
    x11.XSetInputFocus(display, focus, 1, 0)
    x11.XSync(display, 0)

    @atexit.register
    def restore_focus():
        current, policy = c.c_ulong(), c.c_int()
        x11.XGetInputFocus(display, c.byref(current), c.byref(policy))
        if current.value == focus and current.value != previous.value:
            x11.XSetInputFocus(display, previous.value, revert.value, 0)
            x11.XSync(display, 0)

    time.sleep(1)
    current = c.c_ulong()
    x11.XGetInputFocus(display, c.byref(current), c.byref(c.c_int()))
    if (current.value == extra[0]) != focused:
        sys.exit(f'{mode}: focus is not in the requested state')
before = snapshot(pid, tree)
wait_before = {} if tree else {wait: stat(wait)[1] for wait in extra}
start = time.monotonic()
wait_samples = {wait: [] for wait in wait_before}
for offset in range(10, seconds + 1, 10):
    time.sleep(max(0, start + offset - time.monotonic()))
    for wait, old in wait_before.items():
        current = stat(wait)[1]
        wait_samples[wait].append(current - old)
        wait_before[wait] = current
elapsed = time.monotonic() - start
after = snapshot(pid, tree)
if tree:
    x11.XGetInputFocus(display, c.byref(current), c.byref(c.c_int()))
    if (current.value == extra[0]) != focused:
        sys.exit(f'{mode}: focus changed during sampling')
ticks = sum(value - before.get(p, 0) for p, value in after.items())
pss = memory(after, 'Pss')
rss = memory(after, 'Rss')
cpu = ticks / os.sysconf('SC_CLK_TCK') / elapsed * 100
print(f'{mode}: {ticks} ticks / {elapsed:.2f}s, CPU {cpu:.2f}%, PSS {pss / 1024:.2f} MiB, RSS {rss / 1024:.2f} MiB, {len(after)} process(es)', flush=True)
failed = (pss > 6 * 1024 or ticks > 1) if mode == 'daemon-idle' else cpu > 2
if mode.startswith('gpui-'):
    failed = cpu > 1 or pss > 100 * 1024
if mode == 'daemon-loaded':
    failed |= pss > 10 * 1024
for wait, samples in wait_samples.items():
    print(f'wait {wait}: {samples} ticks by 10s interval', flush=True)
    failed |= max(samples) > 1
sys.exit(int(failed))
PY
}

launch_gui() {
    "$1" > "$root/gui.log" 2>&1 &
    gui=$! pids+=("$!")
    window=''
    for ((i=0; i<100; i++)); do
        window=$(xwininfo -root -tree | awk -v title="\"$2\"" 'index($0, title) && !found { print $1; found=1 }')
        if [[ -n $window ]] && xwininfo -id "$window" | grep -q 'Map State: IsViewable'; then
            return
        fi
        if ! kill -0 "$gui"; then cat "$root/gui.log" >&2; return 1; fi
        sleep 0.1
    done
    cat "$root/gui.log" >&2
    return 1
}

failed=0
if [[ $target == gpui ]]; then
    systemctl --user is-active --quiet dbotd.service
    # Keep the real X display, socket and state; do not interact with the app during sampling.
    printf 'GPUI X11 gate: keep the desktop idle during the focus samples.\n'
    [[ -n ${DISPLAY:-} ]] || { printf 'GPUI gate requires an X11 display.\n' >&2; exit 1; }
    xdpyinfo -queryExtensions | grep DRI3 >/dev/null || { printf 'GPUI gate requires X11 DRI3 for Vulkan presentation.\n' >&2; exit 1; }
    launch_gui "$bin/dbot-gui" 'Dbot GPUI'
    sleep 60
    measure gpui-focused 30 "$gui" "$((window))" || failed=1
    measure gpui-unfocused 30 "$gui" "$((window))" || failed=1
    exit "$failed"
fi

export XDG_RUNTIME_DIR=$root/run XDG_STATE_HOME=$root/state XDG_CONFIG_HOME=$root/config XDG_DATA_HOME=$root/data
export XDG_CACHE_HOME=$root/cache DBOT_FAKE_DELAY=30
mkdir -m700 -- "$XDG_RUNTIME_DIR"
mkdir -p -- "$XDG_CONFIG_HOME/dbot"
printf '%s\n' 'usage_cmd = ["printf", "[]"]' 'models_cmd = ["printf", "[]"]' > "$XDG_CONFIG_HOME/dbot/config.toml"
dbotd --fake > "$root/daemon.log" 2>&1 &
daemon=$! pids+=("$!")
for ((i=0; i<100; i++)); do
    [[ ! -S $XDG_RUNTIME_DIR/dbot.sock ]] || break
    kill -0 "$daemon"; sleep 0.05
done
[[ -S $XDG_RUNTIME_DIR/dbot.sock ]] || { cat "$root/daemon.log" >&2; exit 1; }
measure daemon-idle 10 "$daemon" || failed=1
# Boot the GUI only after the daemon-only baseline.
launch_gui "$bin/dbot-gui" 'Dbot GPUI'
# Sample the fake workload separately from the live, hardware-backed GPUI gate.
sleep 10
measure gui-focused 10 "$gui" "$((window))" || failed=1
measure gui-unfocused 10 "$gui" "$((window))" || failed=1
# Fake asks keep the four workers and three wait clients alive across the loaded sample.
for ((i=0; i<4; i++)); do
    ids+=("$(dbot run 'fake:ask' --cwd "$root" --detach)")
done
dbot status --json | jq -e '[.missions[].tasks[] | select(.status == "running")] | length == 4' >/dev/null
waiters=()
for ((i=0; i<3; i++)); do
    dbot wait "${ids[@]}" > "$root/wait-$i.log" 2>&1 &
    waiters+=("$!") pids+=("$!")
done
measure daemon-loaded 30 "$daemon" "${waiters[@]}" || failed=1
exit "$failed"
