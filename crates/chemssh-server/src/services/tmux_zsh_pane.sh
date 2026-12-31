# Runs in /bin/sh within a new tmux pane. Zsh has no --init-command or
# --rcfile, so use a private per-pane ZDOTDIR for the login startup sequence.
# Source the normal per-user files at the usual stages and restore ZDOTDIR
# before the command and first prompt. Never modify the real dotfiles.
tmp=$(mktemp -d "${TMPDIR:-/tmp}/chemssh-tmux-zsh.XXXXXXXX") || exit 1
trap 'rm -f "$tmp/.zshenv" "$tmp/.zprofile" "$tmp/.zshrc" "$tmp/.zlogin"; rmdir "$tmp"' EXIT
export CHEMSSH_TMUX_ZDIR="$tmp"
export CHEMSSH_TMUX_ZDOTDIR_SET="${ZDOTDIR+x}" CHEMSSH_TMUX_ORIG_ZDOTDIR="${ZDOTDIR-}"
for phase in zshenv zprofile zshrc zlogin; do
    rc="$tmp/.$phase"
    cat > "$rc" <<'EOF' || exit 1
if [ "$CHEMSSH_TMUX_ZDOTDIR_SET" = x ]; then
    export ZDOTDIR="$CHEMSSH_TMUX_ORIG_ZDOTDIR"
else
    unset ZDOTDIR
fi
EOF
    printf '%s\n' "_chemssh_rc=\"\${ZDOTDIR-\$HOME}/.$phase\"" '[ ! -r "$_chemssh_rc" ] || . "$_chemssh_rc"' 'unset _chemssh_rc' >> "$rc" || exit 1
    if [ "$phase" = zlogin ]; then
        cat >> "$rc" <<'EOF' || exit 1
command rm -f "$CHEMSSH_TMUX_ZDIR/.zshenv" "$CHEMSSH_TMUX_ZDIR/.zprofile" "$CHEMSSH_TMUX_ZDIR/.zshrc" "$CHEMSSH_TMUX_ZDIR/.zlogin"
command rmdir "$CHEMSSH_TMUX_ZDIR"
unset CHEMSSH_TMUX_ZDIR CHEMSSH_TMUX_ZDOTDIR_SET CHEMSSH_TMUX_ORIG_ZDOTDIR
eval "$CHEMSSH_TMUX_STARTUP"
unset CHEMSSH_TMUX_STARTUP
EOF
    else
        # Respect any changes to ZDOTDIR made by the user's startup files.
        cat >> "$rc" <<'EOF' || exit 1
export CHEMSSH_TMUX_ZDOTDIR_SET="${ZDOTDIR+x}" CHEMSSH_TMUX_ORIG_ZDOTDIR="${ZDOTDIR-}"
export ZDOTDIR="$CHEMSSH_TMUX_ZDIR"
EOF
    fi
done
export ZDOTDIR="$tmp"
exec "$CHEMSSH_TMUX_SHELL" -l -i
