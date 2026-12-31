Describe 'config-graft-activate'
  # From the dev shell, at the repository root:
  #   c=".#checks.$(nix config show system).config-graft-activate"
  #   CONFIG_GRAFT_ACTIVATE=$(nix build --no-link --print-out-paths "$c.program")/bin/config-graft-activate \
  #     shellspec --shell bash "$PWD/modules/tests/activate/config-graft-activate_spec.sh"
  program="${CONFIG_GRAFT_ACTIVATE:?set by checks.<system>.config-graft-activate}"

  # An entry's reconciler logs its link and what else it is given, and fails when its
  # key is in $FAILS.
  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work/entries" "$work/reconciler/bin"
    cd "$work" || return
    export LOG=$work/log FAILS=
    : >"$LOG"
    {
      printf '#!%s\n' "$(command -v bash)"
      cat <<'STUB'
echo "$*" >>"$LOG"
umask >"$LOG.umask"
find roots -type l >"$LOG.links" 2>/dev/null
[[ " $FAILS " != *" ${1#roots/} "* ]]
STUB
    } >reconciler/bin/reconcile
    chmod +x reconciler/bin/reconcile
    : >empty
  }
  BeforeEach 'setup'

  # Declares entries: `$1` is what each is a link to.
  declare_as() {
    local to=$work/$1 key
    shift
    for key; do
      mkdir -p "entries/${key%/*}"
      ln -s "$to" "entries/$key"
    done
  }

  activate() { "$program" "$@"; }
  links() { find roots -type l | sort | paste -sd ' ' -; }
  ran() { paste -sd , "$LOG"; }

  Describe 'running the entries'
    It 'runs each by format, then key, with its BASE link, and none declared by an empty file'
      declare_as reconciler yaml/a.yaml 'json/\x2eb.json' json/a.json directory/z
      declare_as empty json/idle.json
      When run activate entries roots
      The status should be success
      Assert test "$(sort "$LOG" | paste -sd , -)" = 'roots/directory/z,roots/json/\x2eb.json,roots/json/a.json,roots/yaml/a.yaml'
      Assert test "$(sed 's|roots/||; s|/.*||' "$LOG" | uniq | paste -sd , -)" = 'directory,json,yaml'
    End

    It 'runs the ones after a failed one, then fails, naming each that did'
      declare_as reconciler directory/a json/b.json json/c.json yaml/d.yaml
      export FAILS='json/b.json yaml/d.yaml'
      When run activate entries roots
      The status should equal 1
      The stderr should equal "$(printf 'config-graft: failed: %s\n' json/b.json yaml/d.yaml)"
      Assert test "$(ran)" = roots/directory/a,roots/json/b.json,roots/json/c.json,roots/yaml/d.yaml
    End

    It 'fails an entry whose reconciler is gone'
      declare_as nowhere json/a.json
      declare_as reconciler json/b.json
      When run activate entries roots
      The status should equal 1
      The stderr should include 'config-graft: failed: json/a.json'
      Assert test "$(ran)" = roots/json/b.json
    End

    It 'leaves the entries their own umask, and makes the root readable by any user'
      declare_as reconciler json/a.json
      umask 077
      When run activate entries roots
      The status should be success
      The contents of file "$LOG.umask" should equal 0077
      Assert test "$(stat -c %a roots)" = 755
    End

    It 'hands each --dry-run on a dry run'
      declare_as reconciler json/a.json yaml/b.yaml
      When run activate entries roots --dry-run
      The status should be success
      Assert test "$(ran)" = 'roots/json/a.json --dry-run,roots/yaml/b.yaml --dry-run'
    End
  End

  Describe 'forgetting the entries no longer declared'
    populate() {
      mkdir -p roots/json roots/directory
      ln -s /nix/store/a 'roots/json/\x2eapp.json'
      ln -s /nix/store/a 'roots/json/.\x2eapp.json.new'
      ln -s /nix/store/b roots/json/gone.json
      ln -s /nix/store/b roots/json/.gone.json.new
      ln -s /nix/store/c 'roots/directory/\x2eapp.json'
      echo mine >roots/json/file
    }
    BeforeEach 'populate'

    It 'removes their links, by format and key, before any entry runs'
      declare_as reconciler 'json/\x2eapp.json'
      When run activate entries roots
      The status should be success
      Assert test "$(links)" = 'roots/json/.\x2eapp.json.new roots/json/\x2eapp.json'
      Assert test "$(sort "$LOG.links" | paste -sd ' ' -)" = "$(links)"
      Assert test -e roots/json/file
    End

    It 'keeps the link of an entry that is declared but does not run'
      declare_as empty 'json/\x2eapp.json'
      When run activate entries roots
      The status should be success
      Assert test "$(links)" = 'roots/json/.\x2eapp.json.new roots/json/\x2eapp.json'
      Assert test ! -s "$LOG"
    End

    It 'removes every link when nothing is declared'
      When run activate entries roots
      The status should be success
      Assert test -z "$(links)"
    End

    It 'removes the old link of an entry renamed only in case'
      declare_as empty json/GONE.json
      When run activate entries roots
      The status should be success
      Assert test -z "$(links)"
    End

    It 'names only the links it would remove on a dry run, and removes none'
      declare_as empty 'json/\x2eapp.json'
      before=$(links)
      When run activate entries roots --dry-run
      The status should be success
      The lines of output should equal 3
      The line 1 of output should equal 'config-graft: would remove roots/directory/\x2eapp.json, the BASE of an entry no longer declared'
      The output should include 'would remove roots/json/gone.json,'
      The output should include 'would remove roots/json/.gone.json.new,'
      Assert test "$(links)" = "$before"
    End

    It 'says nothing on a dry run with nothing to remove, and makes no root'
      rm -r roots
      When run activate entries roots --dry-run
      The status should be success
      Assert test ! -e roots
    End

    It 'fails when a link cannot be removed, after removing the rest and running the entries'
      Skip if 'root writes anywhere' [ "$(id -u)" = 0 ]
      declare_as reconciler yaml/a.yaml
      chmod 555 roots/directory
      When run activate entries roots
      The status should equal 1
      The stderr should include 'Permission denied'
      The stderr should include 'config-graft: failed: removing roots/directory/\x2eapp.json'
      Assert chmod 755 roots/directory
      Assert test "$(links)" = 'roots/directory/\x2eapp.json'
      Assert test "$(ran)" = roots/yaml/a.yaml
    End
  End

  It 'fails when the root cannot be made, after running the entries'
    declare_as reconciler json/a.json
    : >roots
    When run activate entries roots
    The status should equal 1
    The stderr should include 'config-graft: failed: making roots'
    Assert test "$(ran)" = roots/json/a.json
  End

  It 'fails with no entries directory, and forgets nothing'
    mkdir -p roots/json
    ln -s base roots/json/a.json
    When run activate missing roots
    The status should equal 1
    The stderr should equal 'config-graft: missing, the entries to run, is not a directory'
    Assert test "$(links)" = roots/json/a.json
  End

  Describe 'its arguments'
    Parameters
      'no BASE root' entries
      'a misspelt --dry-run' entries roots --dryrun
      'one too many' entries roots --dry-run --dry-run
    End

    It "refuses $1, and does nothing"
      declare_as reconciler json/a.json
      shift
      When run activate "$@"
      The status should equal 2
      The stderr should start with 'usage: config-graft-activate'
      Assert test ! -s "$LOG"
      Assert test ! -e roots
    End
  End
End
