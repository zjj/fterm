# Source in an interactive Zsh after existing prompt setup.
[[ -o interactive && -z ${__fterm_installed-} ]] || return 0
typeset -g __fterm_installed=1

__fterm_finish() {
    builtin printf '\033]133;D;%d\007' "$?"
}
__fterm_prompt() {
    builtin printf '\033]133;A\007'
}
__fterm_start() {
    builtin printf '\033]133;C\007'
}

typeset -ga precmd_functions=(__fterm_finish "${precmd_functions[@]}" __fterm_prompt)
typeset -ga preexec_functions=(__fterm_start "${preexec_functions[@]}")
