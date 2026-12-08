#!/bin/sh
# Scripted stand-in for an agent CLI: reads DBOT_* env, ignores the prompt (last arg),
# writes result.json like a real worker would, then exits.
#   DBOT_FAKE_DELAY     seconds before reporting (default 1)
#   DBOT_FAKE_QA_FAILS  qa_verify fails slice 0 while DBOT_ROUND < this (default 1)
set -eu
dir=${DBOT_TASK_DIR:?}
round=${DBOT_ROUND:-0}
echo "fake $DBOT_ROLE task ${DBOT_TASK:-?} round $round slice ${DBOT_SLICE:-}"
sleep "${DBOT_FAKE_DELAY:-1}"

case $DBOT_ROLE in
planner)
    json='{"status":"done","summary":"two files","slices":[{"name":"a","files":["a.txt"]},{"name":"b","files":["b.txt"]}]}'
    ;;
impl)
    case ${DBOT_SLICE:-0} in 0) f=a.txt ;; *) f=b.txt ;; esac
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

printf '%s\n' "$json" > "$dir/result.json.tmp"
mv "$dir/result.json.tmp" "$dir/result.json"
