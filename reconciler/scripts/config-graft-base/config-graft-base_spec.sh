Include reconciler/scripts/spec_helper.sh

Describe 'config-graft-base'
  # From the dev shell, at the repository root:
  #   d=$PWD/reconciler/scripts/config-graft-base
  #   CONFIG_GRAFT_BASE_SH=$d/config-graft-base.sh \
  #     shellspec --shell bash "$d/config-graft-base_spec.sh"
  sut="${CONFIG_GRAFT_BASE_SH:?set by the config-graft-base checkPhase}"

  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work/bin"
    cd "$work" || return
    link=roots/json/app.json
  }
  BeforeEach 'setup'

  # Puts a stand-in for `$1`, its body read from stdin, on this example's PATH
  # alone. Not a `stub_tool` stub: those stay in the directory every spec file
  # shares, where an `rm` or `nix-store` would shadow the real one.
  stand_in() {
    {
      printf '#!%s\n' "$(command -v bash)"
      cat
    } >"$work/bin/$1"
    chmod +x "$work/bin/$1"
    export PATH="$work/bin:$PATH"
  }

  Describe 'record'
    record() { run_script "$sut" record --link "$link" "$@"; }

    It 'makes the link and its directory, readable by any user under a private umask'
      umask 077
      When call record --base /nix/store/a-base
      The status should be success
      Assert test "$(readlink "$link")" = /nix/store/a-base
      Assert test "$(stat -c %a roots roots/json | tr '\n' ' ')" = '755 755 '
    End

    It 'replaces a link, leaving no other name behind'
      mkdir -p roots/json
      ln -s /nix/store/a-base "$link"
      When call record --base /nix/store/b-base
      The status should be success
      Assert test "$(readlink "$link")" = /nix/store/b-base
      Assert test "$(ls -A roots/json)" = app.json
    End

    It 'replaces a link to a directory rather than writing inside it'
      mkdir -p roots/json old
      ln -s "$work/old" "$link"
      When call record --base /nix/store/b-base
      The status should be success
      Assert test "$(readlink "$link")" = /nix/store/b-base
      Assert test -z "$(ls -A old)"
    End

    It 'takes over a temporary name an interrupted run left'
      mkdir -p roots/json
      ln -s /nix/store/a-base roots/json/.app.json.new
      When call record --base /nix/store/b-base
      The status should be success
      Assert test "$(readlink "$link")" = /nix/store/b-base
      Assert test "$(ls -A roots/json)" = app.json
    End

    It 'leaves a link that already points there alone'
      mkdir -p roots/json
      ln -s /nix/store/a-base "$link"
      chmod 555 roots/json
      When call record --base /nix/store/a-base
      The status should be success
      Assert chmod 755 roots/json
    End

    It 'fails, keeping the old link, when it cannot be replaced'
      mkdir -p roots/json
      ln -s /nix/store/a-base "$link"
      stand_in mv <<<'echo "mv: Read-only file system" >&2; exit 1'
      When call record --base /nix/store/b-base
      The status should be failure
      The stderr should include 'Read-only file system'
      Assert test "$(readlink "$link")" = /nix/store/a-base
    End

    Describe 'with --add-root'
      # Nix's `gcroots/auto`: a symlink of its own name for each registered link.
      registered() {
        local root count=0
        export NIX_STATE_DIR=$work/state
        mkdir -p state/gcroots/auto
        for root; do
          count=$((count + 1))
          ln -s "$root" "state/gcroots/auto/$count"
        done
      }
      setup_root() {
        link=$work/roots/json/app.json
        mkdir -p roots/json
        ln -s /nix/store/a-base "$link"
        registered /nix/store/x-profile "$work/other" "$link"
        stand_in nix-store <<<'echo "$*" >>nix-store.log; ln -sfn "$2" "$4"; echo "$4"'
      }
      BeforeEach 'setup_root'

      It 'leaves alone a link Nix lists that already points there'
        When call record --base /nix/store/a-base --add-root
        The status should be success
        The output should equal ''
        Assert test ! -e nix-store.log
      End

      It 'registers a link Nix lists that points elsewhere'
        When call record --base /nix/store/b-base --add-root
        The status should be success
        The contents of file nix-store.log should equal "--realise /nix/store/b-base --add-root $link"
      End

      It 'registers a link in a directory it makes'
        rm -r roots
        When call record --base /nix/store/a-base --add-root
        The status should be success
        The contents of file nix-store.log should equal "--realise /nix/store/a-base --add-root $link"
        Assert test "$(readlink "$link")" = /nix/store/a-base
      End

      # What Nix lists beside the link, or in its place, and is not it.
      Describe 'registers a link Nix does not list:'
        unlisted() {
          rm -r state
          case $1 in
            'no such directory') ;;
            'nothing listed') registered ;;
            'an unreadable directory')
              registered "$link"
              chmod 000 state/gcroots/auto
              ;;
            'a file of its name')
              registered
              printf '%s' "$link" >state/gcroots/auto/1
              ;;
            'a pattern that matches it') registered "$work/roots/json/*" "$work/roots/json/app?json" ;;
            'a longer or shorter path') registered "$link.bak" "$work/roots/json" "x$link" ;;
            'another spelling of it') registered "$work/roots//json/app.json" ;;
          esac
        }

        Parameters
          'no such directory'
          'nothing listed'
          'an unreadable directory'
          'a file of its name'
          'a pattern that matches it'
          'a longer or shorter path'
          'another spelling of it'
        End

        It "$1"
          Skip if 'root reads any directory' [ "$1:$(id -u)" = 'an unreadable directory:0' ]
          unlisted "$1"
          When call record --base /nix/store/a-base --add-root
          The status should be success
          The contents of file nix-store.log should equal "--realise /nix/store/a-base --add-root $link"
          if [[ $1 == 'an unreadable directory' ]]; then chmod 755 state/gcroots/auto; fi
        End
      End

      # Names a pattern would match by another's.
      Describe 'takes an odd name as it is:'
        Parameters
          '*.json' 'app.json'
          '[a]pp.json' 'app.json'
          'back\x2dslash.json' 'back-slash.json'
        End

        It "$1"
          link=$work/roots/json/$1
          ln -s /nix/store/a-base "$link"
          rm -r state
          registered "$work/roots/json/$2"
          record --base /nix/store/a-base --add-root
          rm -r state
          registered "$link"
          When call record --base /nix/store/a-base --add-root
          The status should be success
          The contents of file nix-store.log should equal "--realise /nix/store/a-base --add-root $link"
        End
      End

      # The list is read as lines, so such a name is registered every time.
      Describe 'never takes a name as listed that a line could be mistaken for:'
        Parameters
          'one line of a listed name' app.json $'x\n'"$SHELLSPEC_TMPBASE/work/roots/json/app.json"$'\ny'
          'a listed name with a newline' $'two\nlines' ''
          'a newline by another byte' $'two\001lines' $'\n'
        End

        It "$1"
          link=$work/roots/json/$2
          ln -sfn /nix/store/a-base "$link"
          rm -r state
          case $3 in
            '') registered "$link" ;;
            $'\n') registered "$work/roots/json/"$'two\nlines' ;;
            *) registered "$3" ;;
          esac
          When call record --base /nix/store/a-base --add-root
          The status should be success
          The contents of file nix-store.log should equal "--realise /nix/store/a-base --add-root $link"
        End
      End
    End
  End

  Describe 'usage'
    refused() { run_script "$sut" "$@"; }

    Parameters
      'no command'
      'an unknown command' other
      'record without a link' record --base /nix/store/a
      'record without a BASE' record --link roots/json/a
      'record with a bare link name' record --link a --base /nix/store/a
      'record with an unknown option' record --other x
      'record with a missing value' record --link
    End

    It "refuses $1"
      shift
      When run refused "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-base'
    End
  End
End
