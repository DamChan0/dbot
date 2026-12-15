#!/bin/sh
# Scripted stand-in for an agent CLI: reads DBOT_* env, ignores the prompt (last arg),
# writes result.json like a real worker would, then exits.
#   DBOT_FAKE_DELAY     seconds before reporting (default 1)
#   DBOT_FAKE_QA_FAILS  qa_verify fails slice 0 while DBOT_ROUND < this (default 1)
#   DBOT_FAKE_SLICES    slices the planner reports (default 2; files a.txt, b.txt, f2.txt, ...)
#   DBOT_FAKE_WAIT_INBOX  planner waits for this many inbox messages, copies their files (needs jq)
#   DBOT_FAKE_MODE      crash: print a line, exit 3 without result.json;
#                       silent: no output, append typed lines to $DBOT_TASK_DIR/typed, never finish
set -eu
dir=${DBOT_TASK_DIR:?}
round=${DBOT_ROUND:-0}
echo "fake $DBOT_ROLE task ${DBOT_TASK:-?} round $round slice ${DBOT_SLICE:-}"
sleep "${DBOT_FAKE_DELAY:-1}"
case ${DBOT_FAKE_MODE:-} in
crash)
    echo "fake crash output"
    exit 3
    ;;
silent)
    while IFS= read -r l; do printf '%s\n' "$l" >> "$dir/typed"; done
    exit 0
    ;;
esac

# Slice i writes a.txt, b.txt, f2.txt, ...
file_of() {
    case $1 in 0) echo a.txt ;; 1) echo b.txt ;; *) echo "f$1.txt" ;; esac
}
n=${DBOT_FAKE_SLICES:-2}

if [ "$DBOT_ROLE" = planner ] && [ "${DBOT_FAKE_WAIT_INBOX:-0}" -gt 0 ]; then
    i=0
    received='[]'
    while [ "$i" -lt "$DBOT_FAKE_WAIT_INBOX" ] && IFS= read -r line; do
        case $line in
            *"Inbox message "*": read "*)
                msg=${line#*: read }
                msg=${msg% \(attachments listed there are files in the same dir\).}
                jq -er '.files[]' "$msg" | while IFS= read -r file; do
                    cp --reflink=auto -- "$dir/inbox/$file" "$PWD/$file" || exit
                done
                received=$(jq -c --argjson prior "$received" --arg cwd "$PWD" \
                    '$prior + (.files | map($cwd + "/" + .))' "$msg")
                i=$((i + 1))
                ;;
        esac
    done
fi

case $DBOT_ROLE in
planner)
    json='{"status":"done","summary":"'$n' slices","slices":['
    i=0
    while [ "$i" -lt "$n" ]; do
        [ "$i" -gt 0 ] && json="$json,"
        f=$(file_of "$i")
        json="$json{\"name\":\"${f%.txt}\",\"files\":[\"$f\"]}"
        i=$((i + 1))
    done
    json="$json]}"
    ;;
impl)
    f=$(file_of "${DBOT_SLICE:-0}")
    echo "round $round" >> "$f"
    json="{\"status\":\"done\",\"summary\":\"wrote $f\",\"files_changed\":[\"$f\"]}"
    ;;
qa_verify)
    if [ "$round" -lt "${DBOT_FAKE_QA_FAILS:-1}" ]; then
        json='{"status":"failed","summary":"a.txt needs another pass","failed_slices":[0],"blockers":["a.txt incomplete"]}'
    else
        json='{"status":"done","summary":"verified"}'
    fi
    ;;
*)
    json="{\"status\":\"done\",\"summary\":\"$DBOT_ROLE ok\"}"
    ;;
esac

if [ -n "${received:-}" ]; then
    json=$(printf '%s\n' "$json" | jq -c --argjson files "$received" '. + {files: $files}')
fi
printf '%s\n' "$json" > "$dir/result.json.tmp"
mv "$dir/result.json.tmp" "$dir/result.json"
