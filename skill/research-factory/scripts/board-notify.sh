#!/bin/sh
# Notify command for `lab loop`: files each rf.signal/1 (one JSON object on
# stdin) as a task on an agent-board board, or adds a note to the task filed
# for it before. Prints the task id, which lab keeps as the signal's ref.
#
#   [lab.loop]
#   notify = ["sh", ".claude/skills/research-factory/scripts/board-notify.sh", "--board", "<slug>"]
#
# Needs `board` (github.com/syz51/agent-board) and `jq` on PATH. The board
# identity comes from the environment of the session that started the loop.
set -eu

board_slug=""
while [ $# -gt 0 ]; do
    case "$1" in
        --board) board_slug="${2:?--board needs a value}"; shift 2 ;;
        *) echo "board-notify: unknown argument $1" >&2; exit 2 ;;
    esac
done
[ -n "$board_slug" ] || { echo "board-notify: --board is required" >&2; exit 2; }
command -v board >/dev/null || { echo "board-notify: board is not on PATH" >&2; exit 2; }
command -v jq >/dev/null || { echo "board-notify: jq is not on PATH" >&2; exit 2; }

signal=$(cat)
field() { printf '%s' "$signal" | jq -r "$1"; }

schema=$(field '.schema // ""')
case "$schema" in
    rf.signal/1*) ;;
    *) echo "board-notify: expected an rf.signal/1 object, got schema '$schema'" >&2; exit 2 ;;
esac

kind=$(field '.kind')
id=$(field '.id // ""')
[ -n "$id" ] || { echo "board-notify: signal has no id" >&2; exit 2; }
title=$(field '.title')
project=$(field '.project')
ref=$(field '.ref // ""')

errors=$(mktemp)
trap 'rm -f "$errors"' EXIT

note_and_exit() {
    target="$1"
    note=$(printf '%s' "$signal" | jq -r '
        (if .reopened then "came back after going away"
         elif .repeat then "changed"
         else "sent again" end) as $what
        | "lab loop (\(.project)): \(.id) \($what): \(.detail // "")" | .[0:500]')
    board note --kind finding "$target" "$note" >/dev/null
    printf '%s\n' "$target"
    exit 0
}

# A signal filed before (a repeat, or one that went away and came back): add
# to that task while it is open. A done, dropped or deleted task gets a new one.
previous=""
if [ -n "$ref" ]; then
    if shown=$(board show --json "$ref" 2>"$errors"); then
        status=$(printf '%s' "$shown" | jq -r '.task.status // empty')
    elif grep -q not_found "$errors"; then
        status=gone
    else
        echo "board-notify: board show $ref failed: $(cat "$errors")" >&2
        exit 1
    fi
    case "$status" in
        done|dropped|gone) previous="$ref ($status)" ;;
        "") echo "board-notify: no status for $ref in: $shown" >&2; exit 1 ;;
        *) note_and_exit "$ref" ;;
    esac
fi

# Before filing a new task, look for an open task on this board whose body
# starts with "Signal `<id>`", in case an earlier run filed one and crashed or
# timed out before saving its ref.
signal_prefix=$(printf 'Signal `%s`' "$id")
after=""
while :; do
    if [ -n "$after" ]; then
        page=$(board ls --json --board "$board_slug" --open --fields id,status,body --limit 1000 --after "$after" 2>"$errors") || {
            echo "board-notify: board ls failed: $(cat "$errors")" >&2
            exit 1
        }
    else
        page=$(board ls --json --board "$board_slug" --open --fields id,status,body --limit 1000 2>"$errors") || {
            echo "board-notify: board ls failed: $(cat "$errors")" >&2
            exit 1
        }
    fi
    existing=$(printf '%s' "$page" | jq -r --arg pre "$signal_prefix" '
        [
            .[]
            | select((.status // "open") as $s | $s != "done" and $s != "dropped")
            | select((.body // "") | startswith($pre))
            | .id
        ][0] // empty
    ')
    if [ -n "$existing" ]; then
        note_and_exit "$existing"
    fi
    count=$(printf '%s' "$page" | jq 'length')
    [ "$count" -eq 1000 ] || break
    next_after=$(printf '%s' "$page" | jq -r '.[-1].id // empty')
    [ -n "$next_after" ] && [ "$next_after" != "$after" ] || break
    after="$next_after"
done

lesson=$(field '.lesson // ""')
case "$kind" in
    lesson-worse)
        priority=p2
        accept="Lesson $lesson is revised (its rule changed and the change noted in its history) or retired with a note citing the evaluation
lab evaluate no longer reports $lesson as worse, or the lesson is retired" ;;
    measure-failed)
        priority=p2
        accept="The next lab loop run in $project measures without an error" ;;
    lesson-verifiable)
        priority=p3
        accept="lab lesson list shows $lesson as verified, set with a note citing the lab evaluate result" ;;
    lesson-unmeasurable)
        priority=p3
        accept="Lesson $lesson has a metric for which lab evaluate gives a verdict other than unmeasurable, or is verified or retired with --force and a note citing other evidence" ;;
    uncovered-rules)
        priority=p3
        accept="lab retro in $project lists no recurring rule without a lesson
Each rule that needs no practice has an observed lesson whose note says why" ;;
    *)
        priority=p3
        accept="The lab loop in $project no longer reports $id" ;;
esac

prefix=$(printf 'Signal `%s` from `lab loop` in project %s.' "$id" "$project")
if [ -n "$previous" ]; then
    prefix="$prefix It was filed before as $previous."
fi
body=$(printf '%s' "$signal" | jq -r --arg pre "$prefix" '($pre + "\n\n" + .body) | .[0:4000]')
title=$(printf '%s' "$title" | jq -Rr '.[0:72]')
out=$(board add --json --board "$board_slug" --priority "$priority" --auto true \
    --body "$body" --accept "$accept" "$title")
task=$(printf '%s' "$out" | jq -r '.id // empty')
[ -n "$task" ] || { echo "board-notify: could not read the task id from: $out" >&2; exit 1; }
printf '%s\n' "$task"
