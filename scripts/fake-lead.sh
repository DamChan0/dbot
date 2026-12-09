#!/bin/sh
# Scripted stand-in for a lead agent (DBOT_FAKE_LEAD=1 or `dbot daemon --fake`): the chat
# message is the last argument, the reply goes to stdout. Needs `dbot` on PATH and runs in
# the workspace folder with DBOT_WORKSPACE set, like the real lead.
#   "승인 3" / "approve 3"  -> dbot approve 3
#   anything else           -> dbot mission create "<message>"
set -eu
for msg; do :; done # the last argument
ws=${DBOT_WORKSPACE:?}
case $msg in
승인* | approve*)
    n=$(printf '%s' "$msg" | tr -cd '0-9')
    dbot approve "$n" > /dev/null
    echo "미션 $n 계획을 승인했습니다."
    ;;
*)
    out=$(dbot mission create "$msg" --cwd "$PWD" --workspace "$ws")
    echo "미션 ${out#mission } 시작했습니다: $msg"
    ;;
esac
