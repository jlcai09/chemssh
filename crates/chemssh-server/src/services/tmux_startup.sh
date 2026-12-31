# Per-PTY tmux shim. The Rust installer provides chemssh_shell, chemssh_startup,
# chemssh_pane (a POSIX launcher) above this body. Never modify global tmux options.
shim_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 1
clean_path=
old_ifs=$IFS
IFS=:
for item in $PATH; do
    [ "$item" = "$shim_dir" ] && continue
    if [ -n "$clean_path" ]; then clean_path=$clean_path:$item; else clean_path=$item; fi
done
IFS=$old_ifs
PATH=$clean_path
export PATH
real_tmux=$(command -v tmux) || { echo "tmux: command not found" >&2; exit 127; }
# Only recognize the ordinary new-session forms. Anything involving another
# command, an explicit pane command, or unsupported options is passed unchanged.
parse_new_session() {
    socket_flag= socket= name= window= cwd= width= height= detached=0 attach_existing=0
    if [ "$#" -ge 2 ]; then
        case "$1" in
            -L|-S) socket_flag=$1; socket=$2; shift 2 ;;
        esac
    fi
    [ "$#" -eq 0 ] && return 0
    case "$1" in new|new-session) shift ;; *) return 1 ;; esac
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -s|-n|-c|-x|-y)
                [ "$#" -ge 2 ] || return 1
                case "$1" in
                    -s) name=$2 ;; -n) window=$2 ;; -c) cwd=$2 ;;
                    -x) width=$2 ;; -y) height=$2 ;;
                esac
                shift 2 ;;
            -d) detached=1; shift ;;
            -A) attach_existing=1; shift ;;
            -Ad|-dA) attach_existing=1; detached=1; shift ;;
            --) shift; [ "$#" -eq 0 ] || return 1 ;;
            *) return 1 ;;
        esac
    done
    [ "$attach_existing" -eq 0 ] || [ -n "$name" ]
}
run_tmux() {
    if [ -n "$socket_flag" ]; then
        "$real_tmux" "$socket_flag" "$socket" "$@"
    else
        "$real_tmux" "$@"
    fi
}
if ! parse_new_session "$@"; then exec "$real_tmux" "$@"; fi
# Preserve tmux's normal nested-session error for interactive clients.
if [ -n "${TMUX:-}" ] && [ "$detached" -eq 0 ]; then exec "$real_tmux" "$@"; fi
if [ "$attach_existing" -eq 1 ] && run_tmux has-session -t "=$name" 2>/dev/null; then
    exec "$real_tmux" "$@"
fi
shell_path=$(command -v "$chemssh_shell") || {
    echo "ChemSSH: configured tmux shell not available: $chemssh_shell" >&2
    exit 127
}
case "$shell_path" in /*) ;; *) echo "ChemSSH: tmux needs an executable shell path" >&2; exit 1 ;; esac
if [ -z "$chemssh_pane" ]; then
    echo "ChemSSH: tmux startup commands support fish, bash, zsh, and POSIX sh; using native tmux for this shell." >&2
    exec "$real_tmux" "$@"
fi
# Keep the startup policy in the newly created session environment, not the
# temporary ChemSSH shim directory: detached sessions survive terminal closure.
# Explicit -e is applied only to this new session.
set -- new-session -d -P -F '#{session_id}'     -e "CHEMSSH_TMUX_SHELL=$shell_path"     -e "CHEMSSH_TMUX_STARTUP=$chemssh_startup"     -e "CHEMSSH_TMUX_PANE=$chemssh_pane"
[ -z "$name" ] || set -- "$@" -s "$name"
[ -z "$window" ] || set -- "$@" -n "$window"
[ -z "$cwd" ] || set -- "$@" -c "$cwd"
[ -z "$width" ] || set -- "$@" -x "$width"
[ -z "$height" ] || set -- "$@" -y "$height"
# Multi-argument shell-command is executed directly, so initial shell selection
# does not depend on an already-running tmux server's default-shell.
sid=$(run_tmux "$@" /bin/sh -c "$chemssh_pane") || exit $?
[ -n "$sid" ] || exit 1
# Scope the default shell + command to this session; future windows and panes
# get the same startup policy without reinitializing any existing pane.
run_tmux set-option -t "$sid" default-shell "$shell_path" >/dev/null || exit $?
run_tmux set-option -t "$sid" default-command 'exec /bin/sh -c "$CHEMSSH_TMUX_PANE"' >/dev/null || exit $?
if [ "$detached" -eq 0 ]; then
    run_tmux attach-session -t "$sid"
fi
