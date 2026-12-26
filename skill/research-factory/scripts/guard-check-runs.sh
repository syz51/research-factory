#!/bin/sh
# PreToolUse hook for Claude Code and Antigravity: refuses a tool call that
# would delete or edit a stored check run (`.research/lab/checks/*.jsonl`).
# Every `lab check` run is evidence; the skill says never to delete or edit
# stored findings. Off until you add it to a settings or hooks file:
#
#   Claude Code (.claude/settings.json):
#   "PreToolUse": [{ "matcher": "Bash|Edit|Write|MultiEdit|NotebookEdit",
#     "hooks": [{ "type": "command",
#       "command": "sh .claude/skills/research-factory/scripts/guard-check-runs.sh" }] }]
#
#   Antigravity (.agents/hooks.json; commands run with .agents/ as cwd):
#   "PreToolUse": [{ "matcher": "run_command|edit_file|write_file",
#     "hooks": [{ "type": "command",
#       "command": "sh ../.claude/skills/research-factory/scripts/guard-check-runs.sh" }] }]
#
# Payload and response formats:
# - Claude Code (`tool_name`, `tool_input`, `cwd`, `$CLAUDE_PROJECT_DIR`):
#   allows with empty stdout; refuses with `hookSpecificOutput`
#   (`hookEventName: "PreToolUse"`, `permissionDecision: "deny"`,
#   `permissionDecisionReason`).
# - Antigravity (`toolCall.name`, `toolCall.args`, `cwd`, `workspacePaths`,
#   `artifactDirectoryPath`, `hookEventName`): allows with
#   `{"decision":"allow"}`; refuses with `{"decision":"deny","reason":"..."}`.
#
# It refuses:
# - File write/edit tools (Claude Code: Edit, Write, MultiEdit, NotebookEdit;
#   Antigravity: edit_file, write_file, write_to_file, replace_file_content,
#   multi_replace_file_content, sed_file) on a path under .research/lab/checks/.
# - A shell command (`Bash` or `run_command`) part (split at `;`, `&&`, `||`,
#   `|` and newlines outside quotes) that runs rm, rmdir, unlink, shred,
#   truncate, mv, `sed -i`, `perl -i`, `find -delete`, `find -exec rm`, or git
#   rm, mv, clean, checkout or restore (not `restore --staged` alone), and
#   names a path under .research/lab/checks (or `checks/` from .research/lab).
#   After `xargs`, a path named anywhere in the command counts. For direct `rm`
#   or `unlink` (not via `xargs`), targets are allowed when every operand is an
#   untracked regular file at `.research/lab/checks/*.jsonl` inside a git
#   working tree (not tracked in the index or HEAD, not a symlink, not a
#   directory) whose raw git blob hash matches the committed regular-file blob
#   at the same repo-relative path on `origin/HEAD` (falling back to
#   `origin/main` or `origin/master`), so a shared checkout can clear
#   already-merged untracked runs before `git pull --ff-only`.
# - cp, install or ln into .research/lab/checks, tee or `dd of=` on it, and a
#   redirect (`>` or `>>`) into it.
# - rm, rmdir or `git rm` of a directory that holds stored runs (the checks
#   directory, .research/lab, .research, or a project root that has them),
#   also through a glob such as `.research/lab/*`. For rm and rmdir, a target
#   whose directory and checks directory both resolve under a scratch root
#   ($TMPDIR, /tmp, /private/tmp, Antigravity brain/*/scratch or
#   artifactDirectoryPath/scratch, or Orca chat-scratch) and outside
#   $CLAUDE_PROJECT_DIR and Antigravity `workspacePaths` is allowed, so scratch
#   clones and extracts can be cleaned up.
# - `find -delete` or `find -exec rm` from such a directory, unless its -name
#   or -path tests cannot match a run, or it has `-type d`.
# - `git clean` without -n or --dry-run while the repository has untracked
#   runs (with -x or -X, ignored runs count too).
# A leading `cd <dir> &&` or `cd <dir>;` moves the directory that relative
# paths start from; `~` is the home directory. It reads commands as text: a
# command that builds the path at run time, or deletes a directory further
# above the project, passes. It is a guard against mistakes, not a security
# boundary. Anything else, any parse error, or no `jq` on PATH: it allows the
# call. It always exits 0.
set -u

command -v jq >/dev/null 2>&1 || exit 0
# One jq call reads the schema, tool, working directory, tool-level cwd,
# workspace paths, artifact dir, and command or path, one per line; the command
# or path is last, as it can hold newlines. The `.` keeps empty lines at the
# end.
nl='
'
fields=$(jq -r '
def first_str: map(select(type == "string" and length > 0)) | first // "";
def one_line: gsub("[\r\n]"; "");
if type != "object" then empty else
  (if (.toolCall | type) == "object" or (has("hookEventName") and (has("tool_name") | not))
   then "antigravity" else "claude" end) as $schema |
  (if $schema == "antigravity" then
     (if (.toolCall | type) == "object" then .toolCall else {} end) as $tc |
     ([$tc.name] | first_str) as $tool |
     (if ($tc.args | type) == "object" then $tc.args else {} end) as $args |
     ([.cwd, ((.workspacePaths // []) | if type == "array" then .[0] else null end)] | first_str) as $cwd |
     (if $tool == "run_command" or $tool == "Bash" then
        ([$args.Cwd, $args.cwd] | first_str)
      else "" end) as $tool_cwd |
     (if $tool == "run_command" or $tool == "Bash" then
        ([$args.CommandLine, $args.command] | first_str)
      else
        ([$args.Path, $args.path, $args.TargetFile, $args.AbsolutePath, $args.target_file, $args.file_path, $args.notebook_path] | first_str)
      end) as $arg |
     [$schema, $tool, $cwd, $tool_cwd, $arg]
   else
     ([.tool_name] | first_str) as $tool |
     (if (.tool_input | type) == "object" then .tool_input else {} end) as $args |
     ([.cwd] | first_str) as $cwd |
     (if $tool == "Bash" or $tool == "run_command" then
        ([$args.command, $args.CommandLine] | first_str)
      else
        ([$args.file_path, $args.notebook_path, $args.Path, $args.path, $args.TargetFile, $args.AbsolutePath, $args.target_file] | first_str)
      end) as $arg |
     [$schema, $tool, $cwd, "", $arg]
   end) as $r |
  (if (.workspacePaths | type) == "array" then
     (.workspacePaths | map(select(type == "string" and length > 0) | gsub("[\r\n\u001f]"; "")) | join("\u001f"))
   else "" end) as $wps |
  ([.artifactDirectoryPath] | first_str) as $art |
  ($r[0] | one_line),
  ($r[1] | one_line),
  ($r[2] | one_line),
  ($r[3] | one_line),
  $wps,
  ($art | one_line),
  $r[4]
end
' 2>/dev/null && echo .) || exit 0
fields=${fields%"$nl".}
schema=${fields%%"$nl"*}
case "$schema" in
    antigravity | claude) ;;
    *) exit 0 ;;
esac
fields=${fields#*"$nl"}
tool=${fields%%"$nl"*}
fields=${fields#*"$nl"}
cwd=${fields%%"$nl"*}
fields=${fields#*"$nl"}
tool_cwd=${fields%%"$nl"*}
fields=${fields#*"$nl"}
workspace_paths=${fields%%"$nl"*}
fields=${fields#*"$nl"}
artifact_dir=${fields%%"$nl"*}
arg=${fields#*"$nl"}

allow() {
    if [ "$schema" = antigravity ]; then
        printf '{"decision":"allow"}\n'
    fi
    exit 0
}

deny() {
    msg="Refused: this would delete or edit a stored check run ($1). Stored check runs in .research/lab/checks/ are never deleted or edited (research-factory skill, \"Before reporting done\", step 1). A rerun supersedes an earlier run without removing it: commit every run of the session, superseded ones included. Only a person may remove one, outside the agent."
    if [ "$schema" = antigravity ]; then
        jq -cn --arg m "$msg" '{decision: "deny", reason: $m}'
    else
        jq -cn --arg m "$msg" '{hookSpecificOutput: {hookEventName: "PreToolUse", permissionDecision: "deny", permissionDecisionReason: $m}}'
    fi
    exit 0
}

# $1 without surrounding quotes, with `~` expanded, absolute from $2.
abs() {
    a=${1#\'}; a=${a%\'}; a=${a#\"}; a=${a%\"}
    case "$a" in
        \~) a=$HOME ;;
        \~/*) a=$HOME/${a#\~/} ;;
    esac
    case "$a" in /*) printf '%s' "$a" ;; *) printf '%s' "$2/$a" ;; esac
}

# Resolve file tool path $1 from working directory $2, canonicalizing its
# parent directory when it exists so relative paths, `..`, and directory
# symlinks resolve cleanly.
resolve_file_path() {
    _p=$1
    case "$_p" in
        \~) _p=$HOME ;;
        \~/*) _p=$HOME/${_p#\~/} ;;
    esac
    case "$_p" in /*) ;; *) _p="$2/$_p" ;; esac
    _dir=${_p%/*}
    _base=${_p##*/}
    [ -n "$_dir" ] || _dir=/
    if _real_dir=$(cd -- "$_dir" 2>/dev/null && pwd -P); then
        printf '%s/%s' "${_real_dir%/}" "$_base"
    else
        printf '%s' "$_p"
    fi
}

[ -n "$cwd" ] || cwd=$(pwd)
if [ -n "$tool_cwd" ]; then
    case "$tool_cwd" in
        \~) tool_cwd=$HOME ;;
        \~/*) tool_cwd=$HOME/${tool_cwd#\~/} ;;
    esac
    case "$tool_cwd" in
        /*) cwd=$tool_cwd ;;
        *) cwd="$cwd/$tool_cwd" ;;
    esac
fi

case "$tool" in
    Edit | Write | MultiEdit | NotebookEdit | edit_file | write_file | write_to_file | replace_file_content | multi_replace_file_content | sed_file)
        if [ -n "$arg" ]; then
            path=$(resolve_file_path "$arg" "$cwd")
            case "$path" in
                */.research/lab/checks/* | .research/lab/checks/*) deny "$tool $arg" ;;
            esac
        fi
        allow
        ;;
    Bash | run_command) ;;
    *) allow ;;
esac

cmd=$arg
[ -n "$cmd" ] || allow
# Each refusal below needs one of these words as a command word (also after a
# `/`), or names .research/lab/checks, so most commands stop here.
printf '%s\n' "$cmd" | grep -Eq '(^|[[:space:];|&<>/(!{])(rm|rmdir|unlink|shred|truncate|mv|git|sed|perl|find|cp|install|ln|tee|dd)([[:space:];|&<>]|$)|\.research/lab/checks' || allow

# The command with `;`, `|`, `&`, `<` and `>` inside quotes replaced by
# spaces, so that quoted text is not split or read as a redirect.
masked=$(printf '%s\n' "$cmd" | awk -v sq="'" '{
    out = ""
    for (i = 1; i <= length($0); i++) {
        c = substr($0, i, 1)
        if (q == "") { if (c == sq || c == "\"") q = c }
        else if (c == q) q = ""
        else if (index(";|&<>", c)) c = " "
        out = out c
    }
    print out
}')

# A leading `cd <dir> &&` or `cd <dir>;` moves the working directory.
first=$(printf '%s' "$masked" | sed -nE '1s/^[[:space:]]*cd[[:space:]]+([^;&|[:space:]]+)[[:space:]]*(&&|;).*/\1/p')
[ -z "$first" ] || cwd=$(abs "$first" "$cwd")

# Whether a text names a stored run, read from directory $2.
names_runs() {
    printf '%s' "$1" | grep -q '\.research/lab/checks' && return 0
    case "$2" in
        */.research/lab/checks | */.research/lab/checks/*) return 0 ;;
        */.research/lab)
            printf '%s' "$1" | grep -Eq "(^|[[:space:]'\"=])checks(/|[[:space:]'\"]|$)" && return 0
            ;;
    esac
    return 1
}

# Whether path $1 is a stored run or a directory that holds stored runs: a
# checks directory with runs, or .research/lab, .research or a project root
# above one. Sets `run` to one stored run below it, `d` to $1 without links,
# and `run_dir` to the checks directory without links. Leaves pathname
# expansion off, as `scan` has it.
d="" run="" run_dir=""
holds_runs() {
    d="" run="" run_dir=""
    case "$1" in */.research/lab/checks/*) run=$1; return 0 ;; esac
    d=$(cd "$1" 2>/dev/null && pwd -P) || return 1
    set +f
    for c in "$d" "$d/.research/lab/checks" "$d/lab/checks" "$d/checks"; do
        case "$c" in */.research/lab/checks) ;; *) continue ;; esac
        for f in "$c"/*.jsonl; do
            if [ -e "$f" ]; then
                run=$f
                run_dir=$(cd "$c" 2>/dev/null && pwd -P) || run_dir=""
                set -f
                return 0
            fi
        done
    done
    set -f
    return 1
}

# True when resolved path $1 lies strictly under resolved directory $2.
# Rejects empty $2 or "/" so a misconfigured TMPDIR=/ cannot exempt everything.
is_under_resolved() {
    [ -n "$2" ] || return 1
    _r=$(cd "$2" 2>/dev/null && pwd -P) || return 1
    [ -n "$_r" ] && [ "$_r" != / ] || return 1
    case "$1" in "$_r"/*) return 0 ;; esac
    return 1
}

# True when resolved path $1 lies strictly under <resolved $2>/<id>/scratch/.
is_under_brain_scratch() {
    [ -n "$2" ] || return 1
    _r=$(cd "$2" 2>/dev/null && pwd -P) || return 1
    [ -n "$_r" ] && [ "$_r" != / ] || return 1
    case "$1" in
        "$_r"/*)
            _rel=${1#"$_r"/}
            case "$_rel" in
                */scratch/*)
                    _head=${_rel%%/scratch/*}
                    case "$_head" in
                        "" | */*) return 1 ;;
                        *) return 0 ;;
                    esac
                    ;;
            esac
            ;;
    esac
    return 1
}

# True when resolved directory $1 overlaps protected project root $2 (equal,
# inside it, or an ancestor of it).
overlaps_project_root() {
    [ -n "$2" ] || return 1
    _proj=$(cd -- "$2" 2>/dev/null && pwd -P) || return 1
    [ -n "$_proj" ] || return 1
    [ "$1" = "$_proj" ] && return 0
    [ "$_proj" = / ] && return 0
    case "$1" in "$_proj"/*) return 0 ;; esac
    case "$_proj" in "$1"/*) return 0 ;; esac
    return 1
}

# Whether resolved directory $1 lies strictly under an allowed scratch root
# ($TMPDIR, /tmp, /private/tmp, Antigravity brain/*/scratch or
# artifactDirectoryPath/scratch, or Orca chat-scratch) and outside
# $CLAUDE_PROJECT_DIR and Antigravity workspacePaths.
is_scratch_dir() {
    _t=$1
    [ -n "$_t" ] || return 1
    if [ -n "${CLAUDE_PROJECT_DIR:-}" ]; then
        overlaps_project_root "$_t" "$CLAUDE_PROJECT_DIR" && return 1
    fi
    if [ -n "${workspace_paths:-}" ]; then
        _us=$(printf '\037')
        _ws_old_ifs=$IFS
        IFS=$_us
        # shellcheck disable=SC2086
        for _wp in $workspace_paths; do
            IFS=$_ws_old_ifs
            if overlaps_project_root "$_t" "$_wp"; then
                return 1
            fi
            IFS=$_us
        done
        IFS=$_ws_old_ifs
    fi
    is_under_resolved "$_t" "${TMPDIR:-}" && return 0
    is_under_resolved "$_t" /tmp && return 0
    is_under_resolved "$_t" /private/tmp && return 0
    if [ -n "${artifact_dir:-}" ]; then
        is_under_resolved "$_t" "$artifact_dir/scratch" && return 0
    fi
    if [ -n "${ANTIGRAVITY_APP_DATA_DIR:-}" ]; then
        is_under_brain_scratch "$_t" "$ANTIGRAVITY_APP_DATA_DIR/brain" && return 0
    fi
    if [ -n "${HOME:-}" ]; then
        is_under_brain_scratch "$_t" "$HOME/.gemini/antigravity-cli/brain" && return 0
        is_under_brain_scratch "$_t" "$HOME/.gemini/antigravity/brain" && return 0
        is_under_resolved "$_t" "$HOME/Library/Application Support/orca/chat-scratch" && return 0
        is_under_resolved "$_t" "$HOME/.config/orca/chat-scratch" && return 0
        is_under_resolved "$_t" "$HOME/.local/share/orca/chat-scratch" && return 0
    fi
    if [ -n "${XDG_CONFIG_HOME:-}" ]; then
        is_under_resolved "$_t" "$XDG_CONFIG_HOME/orca/chat-scratch" && return 0
    fi
    if [ -n "${XDG_DATA_HOME:-}" ]; then
        is_under_resolved "$_t" "$XDG_DATA_HOME/orca/chat-scratch" && return 0
    fi
    return 1
}

# True when $1 is an untracked regular file at `.research/lab/checks/*.jsonl`
# inside a git working tree (not in the index, not in HEAD, not a symlink, not
# a directory) whose raw git blob hash matches the committed regular-file blob
# at the same repo-relative path on `origin/HEAD` (falling back to
# `origin/main` or `origin/master`).
is_untracked_run_matching_origin() {
    _f=$1
    [ -n "$_f" ] || return 1
    [ ! -L "$_f" ] && [ -f "$_f" ] || return 1
    _base=${_f##*/}
    case "$_base" in
        *.jsonl) ;;
        *) return 1 ;;
    esac
    _parent=${_f%/*}
    [ -n "$_parent" ] || _parent=/
    _parent_real=$(cd -- "$_parent" 2>/dev/null && pwd -P) || return 1
    case "$_parent_real" in
        */.research/lab/checks) ;;
        *) return 1 ;;
    esac
    _full_real="$_parent_real/$_base"
    [ ! -L "$_full_real" ] && [ -f "$_full_real" ] || return 1

    _inside=$(git -C "$_parent_real" rev-parse --is-inside-work-tree 2>/dev/null) || return 1
    [ "$_inside" = true ] || return 1
    _top=$(git -C "$_parent_real" rev-parse --show-toplevel 2>/dev/null) || return 1
    _top_real=$(cd -- "$_top" 2>/dev/null && pwd -P) || return 1
    case "$_full_real" in
        "$_top_real"/*) _rel=${_full_real#"$_top_real"/} ;;
        *) return 1 ;;
    esac
    case "$_rel" in
        .research/lab/checks/*.jsonl | */.research/lab/checks/*.jsonl) ;;
        *) return 1 ;;
    esac

    # Must be untracked: not in index and not in HEAD.
    git --literal-pathspecs -C "$_top_real" ls-files --error-unmatch -- "$_rel" >/dev/null 2>&1 && return 1
    git -C "$_top_real" cat-file -e "HEAD:$_rel" 2>/dev/null && return 1
    _untracked=$(git --literal-pathspecs -C "$_top_real" ls-files --others -- "$_rel" 2>/dev/null) || return 1
    [ -n "$_untracked" ] || return 1

    # Resolve origin/HEAD, falling back to origin/main then origin/master.
    _origin_ref=""
    for _ref in refs/remotes/origin/HEAD refs/remotes/origin/main refs/remotes/origin/master; do
        if git -C "$_top_real" rev-parse --verify --quiet "${_ref}^{commit}" >/dev/null 2>&1; then
            _origin_ref=$_ref
            break
        fi
    done
    [ -n "$_origin_ref" ] || return 1

    # Must be a regular-file blob on origin with matching git blob hash.
    _tree_entry=$(git --literal-pathspecs -C "$_top_real" ls-tree "$_origin_ref" -- "$_rel" 2>/dev/null) || return 1
    [ -n "$_tree_entry" ] || return 1
    case "$_tree_entry" in *"$nl"*) return 1 ;; esac
    _tab=$(printf '\t')
    _meta=${_tree_entry%%"$_tab"*}
    _mode=${_meta%% *}
    _rest=${_meta#* }
    _type=${_rest%% *}
    _origin_hash=${_rest#* }
    case "$_mode" in
        100644 | 100755) ;;
        *) return 1 ;;
    esac
    [ "$_type" = blob ] && [ -n "$_origin_hash" ] || return 1

    _local_hash=$(git -C "$_top_real" hash-object --no-filters -- "$_full_real" 2>/dev/null) || return 1
    [ -n "$_local_hash" ] && [ "$_local_hash" = "$_origin_hash" ]
}

# True when every non-option operand of `rm` or `unlink` (read from directory
# $1) satisfies `is_untracked_run_matching_origin`, with at least one operand.
all_untracked_runs_matching_origin() {
    _dir=$1
    shift
    _count=0
    _end_opts=0
    for _w in "$@"; do
        if [ "$_end_opts" = 0 ]; then
            case "$_w" in
                --) _end_opts=1; continue ;;
                -*) continue ;;
            esac
        fi
        _quoted=0
        case "$_w" in \'*\' | \"*\") _quoted=1 ;; esac
        _p=$(abs "$_w" "$_dir")
        if [ "$_quoted" = 1 ]; then
            _count=$((_count + 1))
            is_untracked_run_matching_origin "$_p" || return 1
        else
            set +f
            _old_ifs=$IFS
            IFS=
            for _e in $_p; do
                IFS=$_old_ifs
                set -f
                _count=$((_count + 1))
                is_untracked_run_matching_origin "$_e" || return 1
            done
            IFS=$_old_ifs
            set -f
        fi
    done
    [ "$_count" -gt 0 ]
}

if printf '%s' "$masked" | grep -Eq '>[>|]?[[:space:]]*["'"'"']?[^[:space:];&|]*\.research/lab/checks'; then
    deny "a redirect into .research/lab/checks"
fi

parts=$(printf '%s\n' "$masked" | sed -E 's/(&&|\|\||[;|])/\
/g')
# Prints what it refuses, for each part of the command on stdin.
scan() {
    while IFS= read -r part; do
        # After xargs, the paths come from an earlier part of the command.
        named=$part
        is_xargs=0
        if printf '%s' "$part" | grep -Eq '(^|[[:space:]])xargs([[:space:]]|$)'; then
            named=$masked
            is_xargs=1
        fi
        # Drop wrappers before the command word.
        words=$(printf '%s' "$part" | sed -E 's/^[[:space:](!{]+//')
        i=0
        while [ $i -lt 4 ]; do
            words=$(printf '%s' "$words" | sed -E \
                -e 's/^(sudo|command|nohup|time|exec|env|xargs)([[:space:]]+-[^[:space:]]+)*[[:space:]]+//' \
                -e 's/^[A-Za-z_][A-Za-z0-9_]*=[^[:space:]]*[[:space:]]+//')
            i=$((i + 1))
        done
        set -f
        # shellcheck disable=SC2086
        set -- $words
        [ $# -gt 0 ] || continue
        verb=${1##*/}
        shift
        dir=$cwd
        if [ "$verb" = git ]; then
            while [ $# -gt 0 ]; do
                case "$1" in
                    -C) [ $# -ge 2 ] || break
                        dir=$(abs "$2" "$dir")
                        shift 2 ;;
                    -c) shift 2 ;;
                    -*) shift ;;
                    *) break ;;
                esac
            done
            [ $# -gt 0 ] || continue
            verb="git $1"
            shift
        fi
        case "$verb" in
            rm | rmdir | unlink | shred | truncate | mv | "git rm" | "git mv" | "git checkout" | "git clean") ;;
            "git restore")
                staged=0 worktree=0
                for w in "$@"; do
                    case "$w" in
                        --staged | -S) staged=1 ;;
                        --worktree | -W) worktree=1 ;;
                        --*) ;;
                        -*S*W* | -*W*S*) staged=1 worktree=1 ;;
                    esac
                done
                [ $staged = 1 ] && [ $worktree = 0 ] && continue ;;
            sed | perl)
                printf '%s' "$part" | grep -Eq '(^|[[:space:]])(-[a-zA-Z]*i|--in-place)' || continue ;;
            find)
                printf '%s' "$part" | grep -Eq '(^|[[:space:]])(-delete([[:space:]]|$)|-(exec|execdir|ok)[[:space:]]+[^[:space:]]*(rm|unlink|shred|mv|truncate)([[:space:]]|$))' || continue ;;
            cp | install | ln)
                # The destination is the last operand.
                dest=""
                for w in "$@"; do
                    case "$w" in -*) ;; *) dest=$w ;; esac
                done
                [ -n "$dest" ] && names_runs "$dest" "$dir" && { echo "$verb into $dest"; break; }
                continue ;;
            tee)
                # Its files are its operands; not what a `<` reads from.
                prev=""
                for w in "$@"; do
                    case "$prev" in "<") prev=$w; continue ;; esac
                    prev=$w
                    case "$w" in -* | "<"*) continue ;; esac
                    names_runs "$w" "$dir" && { echo "tee $w"; break 2; }
                done
                continue ;;
            dd)
                for w in "$@"; do
                    case "$w" in of=*) names_runs "${w#of=}" "$dir" && { echo "dd $w"; break 2; } ;; esac
                done
                continue ;;
            *) continue ;;
        esac
        if names_runs "$named" "$dir"; then
            if [ "$is_xargs" = 0 ] && { [ "$verb" = rm ] || [ "$verb" = unlink ]; } \
                && all_untracked_runs_matching_origin "$dir" "$@"; then
                continue
            fi
            echo "$verb"
            break
        fi
        case "$verb" in
            rm | rmdir | "git rm")
                end_opts=0
                for w in "$@"; do
                    if [ "$end_opts" = 0 ]; then
                        case "$w" in
                            --) end_opts=1; continue ;;
                            -*) continue ;;
                        esac
                    fi
                    p=$(abs "$w" "$dir")
                    # A glob is expanded here as the shell would; no field splitting.
                    set +f
                    old_ifs=$IFS
                    IFS=
                    for e in $p; do
                        IFS=$old_ifs
                        set -f
                        if holds_runs "$e"; then
                            if [ "$verb" != "git rm" ] && is_scratch_dir "$d" && is_scratch_dir "$run_dir"; then
                                continue
                            fi
                            if [ "$verb" = rm ] && [ "$is_xargs" = 0 ] && [ -z "$d" ] \
                                && all_untracked_runs_matching_origin "$dir" "$@"; then
                                break 2
                            fi
                            echo "$verb $w"
                            break 3
                        fi
                    done
                    IFS=$old_ifs
                    set -f
                done
                ;;
            find)
                # Start points: the operands before the first test; `.` by default.
                starts="" tests=""
                for w in "$@"; do
                    if [ -z "$tests" ]; then
                        case "$w" in -* | '(' | '!' | '\(' | '\!') tests=1 ;; *) starts="$starts $w" ;; esac
                    fi
                done
                [ -n "$starts" ] || starts=.
                printf '%s' "$part" | grep -Eq '(^|[[:space:]])-type[[:space:]]+d([[:space:]]|$)' && continue
                for s in $starts; do
                    holds_runs "$(abs "$s" "$dir")" || continue
                    # The run as find would name it.
                    shown=${s%/}${run#"$d"}
                    base=${run##*/}
                    matched="" filtered=""
                    prev=""
                    for w in "$@"; do
                        pat=${w#\'}; pat=${pat%\'}; pat=${pat#\"}; pat=${pat%\"}
                        case "$prev" in
                            -name | -iname)
                                filtered=1
                                # shellcheck disable=SC2254
                                case "$base" in $pat) matched=1 ;; esac ;;
                            -path | -ipath | -wholename | -iwholename)
                                filtered=1
                                # shellcheck disable=SC2254
                                case "$shown" in $pat) matched=1 ;; esac ;;
                            -regex | -iregex) filtered=1 matched=1 ;;
                        esac
                        prev=$w
                    done
                    if [ -z "$filtered" ] || [ -n "$matched" ]; then
                        echo "find from $s, which holds stored runs"
                        break 2
                    fi
                done
                ;;
            "git clean")
                dry=0 ignored=--exclude-standard
                for w in "$@"; do
                    case "$w" in
                        --dry-run) dry=1 ;;
                        --*) ;;
                        -*n*) dry=1 ;;
                    esac
                    case "$w" in --*) ;; -*[xX]*) ignored= ;; esac
                done
                [ $dry = 1 ] && continue
                # shellcheck disable=SC2086
                found=$(git -C "$dir" ls-files --others $ignored -- ':(top)*.research/lab/checks/*.jsonl' 2>/dev/null | head -n 1)
                if [ -n "$found" ]; then
                    echo "git clean, with untracked run $found"
                    break
                fi
                ;;
        esac
    done
}
hit=$(printf '%s\n' "$parts" | scan)
[ -z "$hit" ] || deny "$hit"
allow
