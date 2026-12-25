# Source in an interactive Bash after existing prompt setup.
[[ $- == *i* && -z ${__fterm_installed-} ]] || return 0
__fterm_installed=1

__fterm_finish() {
    builtin printf '\033]133;D;%d\007' "$1"
    return "$1"
}

__fterm_prompt() {
    builtin printf '\033]133;A\007'
    __fterm_armed=1
}

if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
    PS0=$'\033]133;C\007'${PS0-}
elif [[ -z $(trap -p DEBUG) ]]; then
    # Bash 3.2 (including macOS) has no PS0. Don't replace a user's DEBUG trap.
    trap 'if [[ ${__fterm_armed-} == 1 ]]; then
        __fterm_armed=0
        case $BASH_COMMAND in
            "__fterm_capture=\$?"|"__fterm_finish \"\$?\"") ;;
            *) builtin printf "\033]133;C\007" ;;
        esac
    fi' DEBUG
fi

if [[ ${__fterm_bootstrap-} != 1 ]]; then
    if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
        PROMPT_COMMAND=('__fterm_finish "$?"' "${PROMPT_COMMAND[@]}" __fterm_prompt)
    else
        PROMPT_COMMAND='__fterm_finish "$?"; '${PROMPT_COMMAND:+"$PROMPT_COMMAND"$'\n'}'__fterm_prompt'
    fi
fi
