_searchup() {
    local cur prev words cword candidates
    _init_completion -n : || return

    local filters='kind:app kind:file kind:folder kind:document kind:pdf kind:image kind:audio kind:video kind:action'
    if (( cword == 1 || cword == 2 )) && [[ $cur == /* || $cur == '~'* ]]; then
        if (( cword == 1 )) || [[ $prev == find || $prev == --tui || $prev == -- ]]; then
            _filedir
        fi
        return
    fi
    if (( cword == 1 )); then
        if [[ $cur == k* ]]; then
            candidates=$filters
        else
            candidates='find --tui --search --settings --help-window --help --background --quit --version --install --uninstall'
        fi
    elif (( cword == 2 )) && [[ $prev == find || $prev == --tui || $prev == -- ]]; then
        candidates=$filters
        [[ $prev == -- ]] || candidates+=" --help"
    else
        return
    fi
    mapfile -t COMPREPLY < <(compgen -W "$candidates" -- "$cur")
    __ltrim_colon_completions "$cur"
}
complete -F _searchup searchup
