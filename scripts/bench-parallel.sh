#!/usr/bin/env bash
# Parallel-performance bench for dbot (markdown table on stdout).
#   bench-parallel.sh a [N...]   engine overhead: N concurrent solo runs on fake workers (default 1 4 8 16)
#   bench-parallel.sh b [N]      real: N omp tasks at once (default 3), model $BENCH_MODEL
#   bench-parallel.sh all
# Env: DBOT_BIN (dir holding dbot+dbotd, default target/release next to this script, then $PATH),
#      BENCH_DELAY (fake worker seconds, default 1), BENCH_MODEL (default anthropic/claude-sonnet-5-5),
#      BENCH_AGENT (default omp), BENCH_TASK (prompt for B), BENCH_TIMEOUT (B seconds, default 600).
# Every daemon is isolated (own XDG dirs, DBOT_* unset); only processes started here are killed.
# Columns: spawn = submit -> first worker spawned (A: fake worker's model.txt mtime; B: first
# descendant process of dbotd); overhead = wall - BENCH_DELAY (A only); rss = dbotd and
# dbotd+all descendants, peak of 100 ms samples; events/s = events.jsonl lines / wall;
# first-output = submit -> first non-empty `dbot tail` of any run (B only, n/a if unavailable).
set -euo pipefail

here=$(dirname -- "$(realpath -- "$0")")
mode=${1:-all}
shift || true
for v in $(compgen -e | grep '^DBOT_' || true); do [[ $v == DBOT_BIN ]] || unset "$v"; done
bin=${DBOT_BIN:-}
if [[ -z $bin ]]; then
    bin=$here/../target/release
    [[ -x $bin/dbotd ]] || bin=$here/../target/debug
fi
export PATH="$bin:$PATH"
command -v dbotd >/dev/null && command -v dbot >/dev/null || { echo "dbot/dbotd not found (set DBOT_BIN)" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 required" >&2; exit 1; }

delay=${BENCH_DELAY:-1}
model=${BENCH_MODEL:-anthropic/claude-sonnet-5-5}
agent=${BENCH_AGENT:-omp}
task=${BENCH_TASK:-Write the single line hello to hello.txt in the current directory, then finish.}
timeout=${BENCH_TIMEOUT:-600}
root=$(mktemp -d)
daemon=

cleanup() {
    [[ -n $daemon ]] && kill "$daemon" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf -- "$root"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# start_daemon <fake 0|1>: fresh isolated daemon in $root/<n>; sets $daemon and XDG_*.
n=0
start_daemon() {
    n=$((n + 1))
    local d=$root/$n
    export XDG_RUNTIME_DIR=$d/run XDG_STATE_HOME=$d/state XDG_CONFIG_HOME=$d/config
    export XDG_DATA_HOME=$d/data XDG_CACHE_HOME=$d/cache
    mkdir -p -m700 -- "$XDG_RUNTIME_DIR"
    mkdir -p -- "$XDG_CONFIG_HOME/dbot" "$d/cwd"
    printf '%s\n' 'usage_cmd = ["printf", "[]"]' 'models_cmd = ["printf", "[]"]' > "$XDG_CONFIG_HOME/dbot/config.toml"
    if [[ $1 == 1 ]]; then
        DBOT_FAKE_DELAY=$delay dbotd --fake > "$d/daemon.log" 2>&1 &
    else
        dbotd > "$d/daemon.log" 2>&1 &
    fi
    daemon=$!
    for ((i = 0; i < 100; i++)); do
        [[ -S $XDG_RUNTIME_DIR/dbot.sock ]] && return
        sleep 0.1
    done
    cat "$d/daemon.log" >&2
    exit 1
}

stop_daemon() {
    kill "$daemon" 2>/dev/null || true
    wait "$daemon" 2>/dev/null || true
    daemon=
}

# run_batch <fake 0|1> <N> <extra dbot run args...>: prints one TSV row of metrics.
run_batch() {
    local fake=$1 count=$2
    shift 2
    start_daemon "$fake"
    BENCH_FAKE=$fake BENCH_N=$count BENCH_DAEMON=$daemon BENCH_CWD=$root/$n/cwd BENCH_DELAY=$delay \
        BENCH_STATE=$XDG_STATE_HOME/dbot BENCH_TIMEOUT=$timeout python3 - "$@" <<'PY'
import os, subprocess, sys, threading, time

fake = os.environ["BENCH_FAKE"] == "1"
count = int(os.environ["BENCH_N"])
daemon = int(os.environ["BENCH_DAEMON"])
cwd = os.environ["BENCH_CWD"]
state = os.environ["BENCH_STATE"]
deadline = float(os.environ["BENCH_TIMEOUT"])
extra = sys.argv[1:]
page = os.sysconf("SC_PAGE_SIZE") // 1024
tick = os.sysconf("SC_CLK_TCK")


def procs():
    """pid -> (ppid, rss_kib, cpu_ticks) from /proc."""
    out = {}
    for p in os.listdir("/proc"):
        if not p.isdigit():
            continue
        try:
            with open(f"/proc/{p}/stat") as f:
                s = f.read()
            r = s[s.rindex(")") + 2:].split()
            out[int(p)] = (int(r[1]), int(r[21]) * page, int(r[11]) + int(r[12]))
        except (OSError, ValueError, IndexError):
            pass
    return out


def tree(table, root):
    kids = {}
    for pid, (pp, _, _) in table.items():
        kids.setdefault(pp, []).append(pid)
    seen, stack = [], [root]
    while stack:
        p = stack.pop()
        seen.append(p)
        stack.extend(kids.get(p, []))
    return seen


peak_d = peak_t = 0
first_proc = None
first_out = None
stop = False
t0 = time.monotonic()
w0 = time.time()
cpu0 = procs().get(daemon, (0, 0, 0))[2]


def sampler():
    global peak_d, peak_t, first_proc
    while not stop:
        tb = procs()
        if daemon in tb:
            ids = tree(tb, daemon)
            peak_d = max(peak_d, tb[daemon][1])
            peak_t = max(peak_t, sum(tb[p][1] for p in ids))
            if first_proc is None and len(ids) > 1:
                first_proc = time.monotonic() - t0
        time.sleep(0.1)


def outputs(ids):
    global first_out
    while not stop and first_out is None:
        for i in ids:
            try:
                r = subprocess.run(["dbot", "tail", str(i)], capture_output=True, timeout=5)
            except subprocess.SubprocessError:
                continue
            if r.returncode == 0 and r.stdout.strip():
                first_out = time.monotonic() - t0
                return
        time.sleep(0.5)


threading.Thread(target=sampler, daemon=True).start()
ids = []
for i in range(count):
    r = subprocess.run(
        ["dbot", "run", f"bench task {i}" if fake else os.environ.get("BENCH_PROMPT", "bench"),
         "--cwd", cwd, "--detach", *extra],
        capture_output=True, text=True)
    if r.returncode:
        sys.exit(f"dbot run failed: {r.stderr}")
    ids.append(int(r.stdout.strip()))
if not fake:
    threading.Thread(target=outputs, args=(ids,), daemon=True).start()
r = subprocess.run(["dbot", "wait", *map(str, ids)], capture_output=True, timeout=deadline)
wall = time.monotonic() - t0
stop = True
time.sleep(0.15)

spawn = None
if fake:
    ts = []
    for root, _, files in os.walk(state):
        if "model.txt" in files:
            ts.append(os.stat(os.path.join(root, "model.txt")).st_mtime)
    if ts:
        spawn = max(0.0, min(ts) - w0)
else:
    spawn = first_proc
events = 0
for root, _, files in os.walk(state):
    if "events.jsonl" in files:
        with open(os.path.join(root, "events.jsonl"), "rb") as f:
            events += sum(1 for _ in f)
tb = procs()
cpu = (tb.get(daemon, (0, 0, cpu0))[2] - cpu0) / tick
delay = float(os.environ.get("BENCH_DELAY", "1"))


def f(v, fmt="{:.2f}"):
    return "n/a" if v is None else fmt.format(v)


print("\t".join([
    str(count), f(spawn), f(wall), f(wall - delay) if fake else "n/a",
    f(peak_d / 1024, "{:.1f}"), f(peak_t / 1024, "{:.0f}"), f(cpu, "{:.2f}"),
    f(events / wall, "{:.0f}"), f(first_out), str(r.returncode)]))
PY
    stop_daemon
}

header() {
    echo "| N | spawn s | wall s | overhead s | dbotd RSS MiB | tree RSS MiB | dbotd CPU s | events/s | first-output s | wait rc |"
    echo "|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|"
}

row() { sed 's/^/| /; s/\t/ | /g; s/$/ |/'; }

bench_a() {
    echo "### Bench A: engine overhead, fake workers (delay ${delay}s)"
    header
    for c in "${@:-1 4 8 16}"; do
        for k in $c; do run_batch 1 "$k" | row; done
    done
}

bench_b() {
    local c=${1:-3}
    echo "### Bench B: $c real $agent tasks, model $model"
    header
    BENCH_PROMPT=$task run_batch 0 "$c" --agent "$agent" --model "$model" | row
}

case $mode in
a) bench_a "$@" ;;
b) bench_b "$@" ;;
all) bench_a; echo; bench_b ;;
*) echo "usage: $0 a [N...] | b [N] | all" >&2; exit 2 ;;
esac
