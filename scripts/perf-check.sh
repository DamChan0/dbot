#!/usr/bin/env bash
set -euo pipefail

# A private X server permits focus changes without touching the user's desktop.
if [[ ${1:-} != --private-display ]]; then
    exec xvfb-run -a "$0" --private-display
fi
bin=${DBOT_BIN:-$HOME/.local/bin}
export PATH="$bin:$PATH" GDK_BACKEND=x11
root=$(mktemp -d)
pids=() ids=()
cleanup() {
    for id in "${ids[@]}"; do dbot cancel "$id" >/dev/null 2>&1 || :; done
    if ((${#pids[@]})); then kill "${pids[@]}" 2>/dev/null || :; wait || :; fi
    rm -rf -- "$root"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
export XDG_RUNTIME_DIR=$root/run XDG_STATE_HOME=$root/state XDG_CONFIG_HOME=$root/config XDG_DATA_HOME=$root/data
export XDG_CACHE_HOME=$root/cache DBOT_FAKE_DELAY=30
mkdir -m700 -- "$XDG_RUNTIME_DIR"
mkdir -p -- "$XDG_CONFIG_HOME/dbot"
printf '%s\n' 'backend = "pty"' 'usage_cmd = ["printf", "[]"]' 'models_cmd = ["printf", "[]"]' > "$XDG_CONFIG_HOME/dbot/config.toml"
dbotd --fake > "$root/daemon.log" 2>&1 &
daemon=$! pids+=("$!")
for ((i=0; i<100; i++)); do
    [[ ! -S $XDG_RUNTIME_DIR/dbot.sock ]] || break
    kill -0 "$daemon"; sleep 0.05
done
[[ -S $XDG_RUNTIME_DIR/dbot.sock ]] || { cat "$root/daemon.log" >&2; exit 1; }

# Boot the GUI only after the daemon-only baseline. Fake asks keep the four
# workers and three wait clients alive across the full loaded sample.
measure() {
    python3 - "$@" <<'PY'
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
tree = mode.startswith('gui-')
if tree:
    x11 = c.CDLL('libX11.so.6')
    x11.XOpenDisplay.restype = c.c_void_p
    x11.XSetInputFocus.argtypes = [c.c_void_p, c.c_ulong, c.c_int, c.c_ulong]
    x11.XSync.argtypes = [c.c_void_p, c.c_int]
    display = x11.XOpenDisplay(None)
    if not display:
        sys.exit('Cannot open private X display')
    x11.XSetInputFocus(display, extra[0] if mode == 'gui-focused' else 1, 1, 0)
    x11.XSync(display, 0)
    time.sleep(1)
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
ticks = sum(value - before.get(p, 0) for p, value in after.items())
pss = memory(after, 'Pss')
rss = memory(after, 'Rss')
cpu = ticks / os.sysconf('SC_CLK_TCK') / elapsed * 100
print(f'{mode}: {ticks} ticks / {elapsed:.2f}s, CPU {cpu:.2f}%, PSS {pss / 1024:.2f} MiB, RSS {rss / 1024:.2f} MiB, {len(after)} process(es)', flush=True)
failed = (pss > 6 * 1024 or ticks > 1) if mode == 'daemon-idle' else cpu > 2
if mode == 'daemon-loaded':
    failed |= pss > 10 * 1024
for wait, samples in wait_samples.items():
    print(f'wait {wait}: {samples} ticks by 10s interval', flush=True)
    failed |= max(samples) > 1
sys.exit(int(failed))
PY
}

failed=0
measure daemon-idle 10 "$daemon" || failed=1
dbot-gui > "$root/gui.log" 2>&1 &
gui=$! pids+=("$!")
window=''
for ((i=0; i<100; i++)); do
    window=$(xwininfo -root -tree | awk '/"Dbot"/ && !found { print $1; found=1 }')
    [[ -z $window ]] || break
    kill -0 "$gui"; sleep 0.1
done
[[ -n $window ]] || { cat "$root/gui.log" >&2; exit 1; }
# Window mapping precedes application and WebKit initialization.
sleep 10
measure gui-focused 10 "$gui" "$((window))" || failed=1
measure gui-unfocused 10 "$gui" "$((window))" || failed=1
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
