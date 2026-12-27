Include reconciler/scripts/spec_helper.sh

Describe 'reconciler phases'
  # From the dev shell, at the repository root:
  #   d=$PWD/reconciler/tests/phases
  #   c=".#checks.$(nix config show system).reconciler-phases"
  #   RECONCILER_PROBES=$(nix build --no-link --print-out-paths "$c.probes") \
  #   RECONCILER_PROGRAMS=$(nix build --no-link --print-out-paths "$c.programs") \
  #     shellspec --shell bash "$d/phases_spec.sh"
  root="${RECONCILER_PROBES:?set by checks.<system>.reconciler-phases}"
  programs="${RECONCILER_PROGRAMS:?set by checks.<system>.reconciler-phases}"

  # Writes a stub for the tool named `$1` into the example's own `bin`, which
  # only that example's PATH holds, since a phase calls each tool by its real
  # name. Its body is read from stdin as bash; every stub logs "<name> <argv>"
  # to $CALLS, as `stub_tool`'s do.
  tool() {
    {
      printf '#!%s\n' "$(command -v bash)"
      printf 'printf "%%s %%s\\n" %s "$*" >> "$CALLS"\n' "$1"
      cat
    } >"$work/bin/$1"
    chmod +x "$work/bin/$1"
  }

  # A stub config-graft logs its argv and appends the DESIRED it was given to the
  # target, or fails for the DESIRED named by $STUB_FAILS. With --check it logs to
  # $CHECKS instead, prints $STUB_WARNING, and exits $STUB_CHECK. A stub defaults
  # answers `read` with $STUB_READ, and `export` as $STUB_EXPORT says (fail, empty
  # or good), and fails `import` when $STUB_IMPORT is `fail`. A stub guard exits
  # $STUB_SKIP for `skip`, writes an app to the quit list and exits $STUB_QUIT for
  # `quit`, and exits $STUB_RELAUNCH for `relaunch`. pgrep is only ever named.
  # A stub systemctl prints $STUB_SERVICE, by default a user with the ids of
  # whoever runs the spec, so `install` may give it files; getent names that user
  # $STUB_USER, in the groups $STUB_GROUPS; and setpriv runs what follows its
  # `--`, as the same user.
  service() { printf '%s\n' "UID=$2" "GID=$3" "User=$1" "SupplementaryGroups=${4-}"; }

  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work/bin"
    cd "$work" || return
    export CALLS=$work/calls.log CHECKS=$work/checks.log
    : >"$CALLS"
    export PATH="$work/bin:$SPEC_BASE_PATH"
    export STUB_READ=0 STUB_EXPORT=good STUB_IMPORT=ok
    export STUB_SKIP=0 STUB_QUIT=0 STUB_RELAUNCH=0 STUB_CHECK=3
    unset STUB_FAILS STUB_WARNING RECONCILER_PRE_GUARD RECONCILER_POST_GRAFT
    unset RECONCILER_PRE_RECORD RECONCILER_RELOAD RECONCILER_RELEASE
    ids="$(id -u) $(id -g)"
    export STUB_USER=app STUB_GROUPS=
    STUB_SERVICE=$(service app "${ids% *}" "${ids#* }")
    export STUB_SERVICE
    {
      printf '#!%s\n' "$(command -v bash)"
      cat <<'STUB'
if [ "${*: -1}" = --check ]; then
  echo "config-graft $*" >> "$CHECKS"
  [ -z "${STUB_WARNING:-}" ] || echo "$STUB_WARNING" >&2
  exit "$STUB_CHECK"
fi
echo "config-graft $*" >> "$CALLS"
if [ "$3" = "${STUB_FAILS:-}" ]; then
  echo "stub: refused $2" >&2
  exit 3
fi
if [ "$1" != directory ]; then echo "$3" >> "$2"; fi
STUB
    } >"$work/bin/config-graft"
    chmod +x "$work/bin/config-graft"
    tool defaults <<'STUB'
case $1:$STUB_EXPORT in
  read:*) exit "$STUB_READ" ;;
  export:fail) echo "stub: export failed" >&2; exit 1 ;;
  export:empty) : > "$3" ;;
  export:good) echo exported > "$3" ;;
  import:*) [ "$STUB_IMPORT" = ok ] || { echo "stub: import failed" >&2; exit 1; } ;;
esac
STUB
    tool config-graft-running-apps <<'STUB'
case $1 in
  skip) exit "$STUB_SKIP" ;;
  quit)
    while [ "$1" != --quit-list ]; do shift; done
    echo com.example.App > "$2"
    exit "$STUB_QUIT"
    ;;
  relaunch) exit "$STUB_RELAUNCH" ;;
esac
STUB
    tool config-graft-base </dev/null
    tool pgrep </dev/null
    tool systemctl <<'STUB'
[ -n "$STUB_SERVICE" ] || exit 1
echo "$STUB_SERVICE"
STUB
    tool getent <<'STUB'
case $1 in
  passwd) [ -n "$STUB_USER" ] || exit 2; echo "$STUB_USER:x:$2:1::/:/bin/sh" ;;
  initgroups) echo "$2 $STUB_GROUPS" ;;
esac
STUB
    tool setpriv <<'STUB'
while [ "$1" != -- ]; do shift; done
shift
exec "$@"
STUB
    format=json
    target=app.json
    desired=/desired.json
    createIfMissing=1
    removing=
    unit=app
    base=
    basePath=
    baseRecord=
    privateCopy=$work/copy
    hostRoot=/
    quitTimeout=10
    asUser=
    pgrepNameLimit=15
    configGraftArgs=()
    skipIfRunning=()
    restartIfChanged=()
    decodeEncodeFlags=()
    ownAttributes=()
  }
  BeforeEach 'setup'

  # Makes a DESIRED that exists, which a unit entry copies.
  real_desired() {
    echo desired >desired.json
    desired=$work/desired.json
  }

  # Whether the stub's log holds exactly `$1` as a line.
  called_exactly() { grep -qxF -- "$1" "$CALLS"; }

  # Makes `link`, a BASE link: its `base` is what an entry applied last, and its
  # `target` what it applied it to, `$1` or the example's own.
  applied() {
    mkdir -p holder
    echo last >holder/base
    echo "${1-$target}" >holder/target
    ln -s holder link
  }

  # Makes `link` as an entry whose DESIRED was outside the store leaves it: a
  # `target` (`$1`, or the example's own) and no `base`.
  applied_outside() {
    applied "$@"
    rm holder/base
  }

  # Runs a probe's own `bin/reconcile` with `$@` (the BASE link, then `--dry-run`),
  # its prologue sourcing the attributes the example set.
  reconcile() {
    probe=$1
    shift
    declare -p format target desired createIfMissing removing unit base basePath \
      baseRecord privateCopy hostRoot quitTimeout asUser pgrepNameLimit configGraftArgs \
      skipIfRunning restartIfChanged decodeEncodeFlags \
      "${ownAttributes[@]}" >"$work/attrs.sh"
    RECONCILER_ATTRS=$work/attrs.sh "$root/$probe" "$@"
  }

  Describe 'the driver'
    It 'prints each command on a dry run instead of running it'
      applied
      baseRecord=/record
      configGraftArgs=(--merge-key=name)
      When run reconcile file link --dry-run
      The status should be success
      The line 1 of output should equal 'config-graft: Reconciling managed json file app.json'
      The line 2 of output should equal "config-graft json app.json /desired.json link/base --merge-key=name"
      The line 3 of output should equal 'config-graft-base record --link link --base /record --add-root'
      The line 4 of output should equal 'config-graft: Would run reloadPhase for app.json'
      The lines of output should equal 4
      Assert test ! -s "$CALLS"
    End

    It 'refuses a hook that turns a dry run off'
      export RECONCILER_PRE_GUARD='dryRun='
      When run reconcile file link --dry-run
      The status should be failure
      The stderr should include 'dryRun: readonly variable'
      Assert not_called 'config-graft '
    End

    It 'refuses a hook that sets an attribute no phase may change'
      export RECONCILER_PRE_GUARD='target=elsewhere.json'
      When run reconcile file
      The status should be failure
      The stderr should include 'target: readonly variable'
      Assert not_called 'config-graft '
    End

    It 'lets a hook set BASE'
      applied
      export RECONCILER_PRE_GUARD='base=/other-base.json'
      When run reconcile file link
      The status should be success
      The output should include 'Reconciling managed json file app.json'
      Assert called 'config-graft json app.json /desired.json /other-base.json'
    End

    It 'removes the quit list once it exits'
      restartIfChanged=(com.example.App)
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      Assert test ! -e "$(grep -o -- '--quit-list [^ ]*' "$CALLS" | head -n 1 | cut -d' ' -f2)"
    End
  End

  # Attributes an entry adds, by names a function might use for a variable of its
  # own. The EXIT trap of a run that ends inside a function sees that one's locals.
  Describe 'an attribute of the user'
    # Gives the entry an attribute of each name in `$@`, and a hook, `$shows`, that
    # prints what they hold, which should be `$own`.
    attributes() {
      ownAttributes=("$@")
      shows='echo "own:' own='own:'
      for name in "$@"; do
        declare -g "$name=own-$name"
        shows+=" \$$name"
        own+=" own-$name"
      done
      shows+='"'
    }

    Describe 'on a unit entry whose start fails'
      Parameters
        'systemd does not answer' / 'systemctl cannot ask systemd for its user'
        'a mount hides /proc' /nowhere 'a mount of the service hides /proc'
      End

      It "keeps its value for releasePhase when $1"
        attributes directory recordedIn shown property serviceUid serviceGid userEntry \
          userName groups group getentStatus properties userGroups service \
          exitStatus hookStatus
        real_desired
        export STUB_SERVICE='' RECONCILER_RELEASE=$shows
        hostRoot=$2
        When run reconcile unit link
        The status should equal 1
        The output should equal "$own"
        The stderr should include "$3"
      End
    End
  End

  Describe 'guardPhase, and on Darwin quitPhase and releasePhase'
    It 'asks about no app and quits nothing for an entry that names none'
      When run reconcile file
      The status should be success
      The output should include 'Reconciling'
      Assert not_called config-graft-running-apps
    End

    It 'reconciles while no listed process runs, on Linux cutting names'
      skipIfRunning=('Other App' MeetingBar)
      When run reconcile linuxFile
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft-running-apps skip --entry app.json --pgrep $work/bin/pgrep --name-limit 15 -- Other App MeetingBar"
      Assert called 'config-graft json'
    End

    It 'asks about bundle ids on Darwin, as asUser'
      skipIfRunning=(com.example.App)
      asUser=alice
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft-running-apps skip --entry app.json --as-user alice -- com.example.App'
    End

    It 'asks about bundle ids as itself with no asUser'
      skipIfRunning=(com.example.App)
      When run reconcile domain
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft-running-apps skip --entry app.json -- com.example.App'
    End

    It 'skips the entry, with success, while one runs'
      skipIfRunning=(MeetingBar)
      export STUB_SKIP=1
      When run reconcile file
      The status should be success
      Assert not_called 'config-graft '
    End

    It "fails the entry on the guard's own failure"
      skipIfRunning=(MeetingBar)
      export STUB_SKIP=2
      When run reconcile file
      The status should equal 2
      Assert not_called 'config-graft '
    End

    It 'quits the listed apps, reconciles, and relaunches them'
      restartIfChanged=(com.example.App com.example.Other)
      quitTimeout=5
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft-running-apps quit --entry app.json --quit-timeout 5 --quit-list "
      Assert called '-- com.example.App com.example.Other'
      Assert called 'config-graft json'
      Assert called "config-graft-running-apps relaunch --entry app.json --quit-list "
    End

    It 'quits and relaunches as asUser, and quits nothing on a dry run'
      restartIfChanged=(com.example.App)
      asUser=alice
      When run reconcile darwinFile "" --dry-run
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft-running-apps quit --entry app.json --as-user alice --quit-timeout 10 --quit-list "
      Assert called ' --dry-run -- com.example.App'
      Assert called "config-graft-running-apps relaunch --entry app.json --as-user alice --quit-list "
    End

    It 'relaunches after a failed graft, and fails with the graft'
      restartIfChanged=(com.example.App)
      export STUB_FAILS=/desired.json
      When run reconcile darwinFile
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert called 'config-graft-running-apps relaunch'
    End

    It 'fails an entry whose relaunch fails'
      restartIfChanged=(com.example.App)
      export STUB_RELAUNCH=5
      When run reconcile darwinFile
      The status should equal 5
      The output should include 'Reconciling'
    End

    It "keeps a failed graft's status when the relaunch after it fails too"
      restartIfChanged=(com.example.App)
      export STUB_FAILS=/desired.json STUB_RELAUNCH=5
      When run reconcile darwinFile
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert called 'config-graft-running-apps relaunch'
    End

    It 'names the relaunch under CONFIG_GRAFT_DEBUG, after a failed graft too'
      export CONFIG_GRAFT_DEBUG=1 STUB_FAILS=/desired.json
      When run reconcile darwinFile
      The status should equal 3
      The line 1 of output should equal 'config-graft: running guard'
      The output should include 'config-graft: running graft'
      The output should end with 'config-graft: running release'
      The stderr should equal 'stub: refused app.json'
    End
  End

  # Each Darwin probe's quit, whose target a domain exports first.
  Describe 'quitPhase and releasePhase'
    Parameters
      darwinFile json app.json
      domain plist com.example.app
    End

    restarting() {
      format=$1
      target=$2
      baseRecord=/record
      restartIfChanged=(com.example.App)
    }

    # The stubs' calls in order, each by its name and first argument, an export
    # left out.
    steps() {
      grep -v '^defaults export' "$CALLS" | cut -d' ' -f1,2 | paste -sd , -
    }

    It "quits no app and grafts nothing when the merge would change nothing in the $1 entry, and records it"
      restarting "$2" "$3"
      export STUB_CHECK=0 STUB_WARNING='stub: a warning'
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal 'stub: a warning'
      Assert test "$(steps)" = 'config-graft-base record'
      Assert test "$(wc -l <"$CHECKS")" -eq 1
    End

    It "asks once about the $1 entry, before it quits an app, and again only for its reload"
      restarting "$2" "$3"
      export STUB_WARNING='stub: a warning'
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert test "$(steps | cut -d, -f1-2)" = "config-graft-running-apps quit,config-graft $2"
      Assert test "$(wc -l <"$CHECKS")" -eq 2
    End

    It "fails the $1 entry with the check's status and error, and quits no app, when the merge cannot succeed"
      restarting "$2" "$3"
      export STUB_CHECK=1 STUB_WARNING='stub: not valid'
      When run reconcile "$1" link
      The status should equal 1
      The output should include 'Reconciling'
      The line 1 of stderr should equal 'stub: not valid'
      The line 2 of stderr should equal "config-graft: warning: Leaving $3 alone, and quitting no app: config-graft cannot merge it"
      Assert test "$(steps)" = ''
    End

    It "skips the $1 entry when a quit blocks it, and still relaunches"
      restarting "$2" "$3"
      export STUB_QUIT=1
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert not_called 'config-graft '
      Assert not_called config-graft-base
      Assert called 'config-graft-running-apps relaunch'
    End

    It "fails the $1 entry when a quit fails, after the relaunch"
      restarting "$2" "$3"
      export STUB_QUIT=4
      When run reconcile "$1" link
      The status should equal 4
      The output should include 'Reconciling'
      Assert not_called 'config-graft '
      Assert called 'config-graft-running-apps relaunch'
    End
  End

  Describe 'a domain whose app has quit'
    Parameters
      fails 'exit 1' 'defaults export failed'
      'writes nothing' ': >"$3"; exit' 'defaults export wrote nothing'
    End

    It "is exported again, and skipped when that export $1"
      format=plist
      target=com.example.app
      restartIfChanged=(com.example.App)
      tool defaults <<STUB
if [ "\$1" = export ]; then
  if [ -e quit ]; then $2; fi
  echo exported >"\$3"
  : >quit
fi
STUB
      When run reconcile domain
      The status should be success
      The output should include 'Reconciling'
      The stderr should include "$3"
      Assert not_called 'config-graft '
      Assert not_called 'defaults import'
      Assert called 'config-graft-running-apps relaunch'
    End
  End

  # The app saves and exits between the export and the question whether it runs,
  # so no app has to quit.
  It 'keeps what an app saved to a domain just before it exited by itself'
    format=plist
    target=com.example.app
    restartIfChanged=(com.example.App)
    echo before >stored
    tool defaults <<'STUB'
case $1 in
  export) cp stored "$3" ;;
  import) cp "$3" stored ;;
esac
STUB
    tool config-graft-running-apps <<<'[ "$1" != quit ] || echo saved >stored'
    When run reconcile domain
    The status should be success
    The output should include 'Reconciling'
    The line 1 of contents of file stored should equal saved
    The line 2 of contents of file stored should equal /desired.json
  End

  # Every probe holds its own copy of the guard, which kcov counts file by file.
  Describe "another probe's guardPhase"
    Parameters
      domain
      directory
      linuxFile
      unit
      darwinFile
    End

    BeforeEach 'real_desired'

    It "runs the $1 entry's guard before the merge"
      skipIfRunning=(MeetingBar)
      When run reconcile "$1"
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft-running-apps skip'
    End

    It "skips the $1 entry, with success, while a process runs"
      skipIfRunning=(MeetingBar)
      export STUB_SKIP=1
      When run reconcile "$1"
      The status should be success
      Assert not_called 'config-graft '
    End

    It "fails the $1 entry on the guard's own failure"
      skipIfRunning=(MeetingBar)
      export STUB_SKIP=2
      When run reconcile "$1"
      The status should equal 2
      Assert not_called 'config-graft '
    End
  End

  # Every probe holds its own copy of the arguments' check too.
  Describe 'an option in place of the BASE link'
    Parameters
      file --dry-run
      domain --dry-run
      directory --dry-run
      linuxFile --dry-run
      darwinFile --dry-run
      unit --dry-run
      file --help
    End

    It "is refused by the $1 entry before any phase, naming the order: $2"
      When run reconcile "$1" "$2"
      The status should equal 2
      The stderr should end with '[<link> [--dry-run]]'
      Assert test ! -s "$CALLS"
    End
  End

  # Every probe holds its own copy of these two phases too.
  Describe 'basePhase and recordPhase'
    Parameters
      file ' --add-root'
      domain ' --add-root'
      directory ' --add-root'
      linuxFile ''
      darwinFile ''
    End

    It "take BASE from the $1 entry's link, and record what it applied"
      applied
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert called '/desired.json link/base'
      Assert called_exactly "config-graft-base record --link link --base /record$2"
    End

    It "merge the $1 entry with no BASE before its first record"
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert not_called link/base
      Assert called 'config-graft-base record'
    End

    It "take no BASE from the $1 entry's link when it is another target's"
      applied elsewhere.json
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'config-graft: Starting fresh on app.json: this entry last applied to elsewhere.json'
      Assert not_called link/base
      Assert called 'config-graft-base record'
    End

    It "take no BASE from the $1 entry's link when it names no target"
      applied
      rm holder/target
      When run reconcile "$1" link
      The status should be success
      The output should include 'config-graft: Starting fresh on app.json: this entry last applied to another target'
      Assert not_called link/base
    End

    It "take BASE from the $1 entry's link when its target ends in a newline"
      target=$'app.json\n'
      applied
      When run reconcile "$1" link
      The status should be success
      The output should not include 'Starting fresh'
      Assert called link/base
    End

    It "warn when what the $1 entry's link points at is gone"
      ln -s collected link
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal 'config-graft: warning: Pruning nothing from app.json: what was last applied, link/base, is gone from the Nix store'
      Assert not_called link/base
      Assert called 'config-graft-base record'
    End

    It "take no BASE for the $1 entry after a DESIRED outside the store, whose BASE its link does not hold"
      applied_outside
      When run reconcile "$1" link
      The status should be success
      The output should include 'config-graft: Pruning nothing from app.json: what was last applied came from outside the Nix store'
      Assert not_called link/base
    End

    It "record nothing for the $1 entry without a link"
      When run reconcile "$1"
      The status should be success
      The output should include 'Reconciling'
      Assert not_called config-graft-base
    End

    It "record nothing for the $1 entry when it is skipped"
      baseRecord=/record
      skipIfRunning=(MeetingBar)
      export STUB_SKIP=1
      When run reconcile "$1" link
      The status should be success
      Assert not_called config-graft-base
    End

    It "record nothing for the $1 entry when its graft fails"
      baseRecord=/record
      export STUB_FAILS=/desired.json
      When run reconcile "$1" link
      The status should be failure
      The output should include 'Reconciling'
      The stderr should include 'stub: refused'
      Assert not_called config-graft-base
    End
  End

  Describe 'reloadPhase'
    # Each probe and its target.
    Parameters
      file app.json
      domain com.example.app
      directory tree
      linuxFile app.json
      unit app.json
      darwinFile app.json
    End

    entry() {
      target=$1
      real_desired
      mkdir record
      echo desired >record/base
      baseRecord=$work/record
      export RECONCILER_RELOAD='cp -- "$CALLS" reload.log'
    }

    # Whether what the merge leaves once it is done was there when `reload` ran.
    ran_last() {
      grep -q '^config-graft ' reload.log || return
      case $1 in
        domain) grep -q '^defaults import' reload.log && grep -q '^config-graft-base record' reload.log ;;
        *) grep -q '^config-graft-base record' reload.log ;;
      esac
    }

    It "runs reload last when the $1 entry's merge changes the target"
      entry "$2"
      export STUB_WARNING='stub: a warning'
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert ran_last "$1"
      Assert test "$(wc -l <"$CHECKS")" -eq 1
    End

    # A unit entry's check is in the log too, as what setpriv ran.
    only_checked_and_recorded() {
      ! grep -q '^config-graft ' "$CALLS" && grep -q '^config-graft-base record' "$CALLS"
    }

    It "neither merges nor runs reload when the $1 entry's merge would change nothing, and records it"
      entry "$2"
      export STUB_CHECK=0 STUB_WARNING='stub: a warning'
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal 'stub: a warning'
      Assert not_called 'defaults import'
      Assert test ! -e reload.log
      Assert only_checked_and_recorded
    End

    It "merges the $1 entry, and runs reload, when the check fails"
      entry "$2"
      export STUB_CHECK=1
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert ran_last "$1"
    End

    It "fails the $1 entry when its reload, which runs last, fails"
      entry "$2"
      export RECONCILER_RELOAD='cp -- "$CALLS" reload.log; exit 7'
      When run reconcile "$1" link
      The status should equal 7
      The output should include 'Reconciling'
      Assert ran_last "$1"
    End

    # Whether reload ran, once.
    ran_once() { [ "$(cat ran 2>/dev/null)" = ran ]; }

    It "runs reload when a step after the $1 entry's merge fails, and keeps that status"
      entry "$2"
      export RECONCILER_RELOAD='echo ran >>ran; tempFiles+=("$PWD/temporary"); : >temporary; exit 7'
      export RECONCILER_PRE_RECORD='exit 6'
      When run reconcile "$1" link
      The status should equal 6
      The output should include 'Reconciling'
      Assert ran_once
      Assert test ! -e temporary
    End

    It "runs no reload when the $1 entry's merge fails"
      entry "$2"
      export RECONCILER_RELOAD='echo ran >>ran' STUB_FAILS=$desired
      [ "$1" != unit ] || STUB_FAILS=$privateCopy-desired
      When run reconcile "$1" link
      The status should be failure
      The output should include 'Reconciling'
      The stderr should include 'stub: refused'
      Assert test ! -e ran
    End

    It "runs no reload on a dry run of the $1 entry whose later step fails"
      entry "$2"
      export RECONCILER_RELOAD='echo ran >>ran' RECONCILER_PRE_RECORD='exit 6'
      When run reconcile "$1" link --dry-run
      The status should equal 6
      The output should include 'Reconciling'
      Assert test ! -e ran
    End

    It "says on a dry run that the $1 entry would run reload, only when it would"
      entry "$2"
      When run reconcile "$1" link --dry-run
      The status should be success
      The output should include "config-graft: Would run reloadPhase for $2"
      Assert test ! -e reload.log
    End

    It "says nothing of reload on a dry run that would change nothing for the $1 entry"
      entry "$2"
      export STUB_CHECK=0
      When run reconcile "$1" link --dry-run
      The status should be success
      The output should not include 'reload'
      The output should not include 'config-graft plist'
      The output should not include 'defaults import'
    End
  End

  Describe 'a reload owed to a merge'
    owed() { export RECONCILER_RELOAD='echo reload >>"$CALLS"'; }
    BeforeEach 'owed'

    ran() { grep -c '^reload$' "$CALLS"; }

    It 'runs when postGraft fails'
      export RECONCILER_POST_GRAFT='exit 4'
      When run reconcile file
      The status should equal 4
      The output should include 'Reconciling'
      Assert [ "$(ran)" = 1 ]
    End

    It 'runs when a hook ends the run early'
      export RECONCILER_POST_GRAFT='exit 0'
      When run reconcile file
      The status should be success
      The output should include 'Reconciling'
      Assert [ "$(ran)" = 1 ]
    End

    It 'fails a run a hook ended early when it fails'
      export RECONCILER_POST_GRAFT='exit 0' RECONCILER_RELOAD='exit 7'
      When run reconcile file
      The status should equal 7
      The output should include 'Reconciling'
    End

    It 'stops at its first failing command, as anywhere else'
      export RECONCILER_POST_GRAFT='exit 4' RECONCILER_RELOAD='false; echo reload >>"$CALLS"'
      When run reconcile file
      The status should equal 4
      The output should include 'Reconciling'
      Assert [ "$(ran)" = 0 ]
    End

    It 'runs when the run is interrupted, which still ends by the signal'
      export RECONCILER_POST_GRAFT='kill -TERM "$$"'
      When run reconcile file
      The status should equal 143
      The output should include 'Reconciling'
      The stderr should include 'Terminated'
      Assert [ "$(ran)" = 1 ]
    End

    It 'does not run again when it was interrupted itself'
      export RECONCILER_RELOAD='echo reload >>"$CALLS"; kill -TERM "$$"'
      When run reconcile file
      The status should equal 143
      The output should include 'Reconciling'
      The stderr should include 'Terminated'
      Assert [ "$(ran)" = 1 ]
    End

    It 'does not run for a domain whose postGraft failed, which was not imported'
      format=plist
      target=com.example.app
      export RECONCILER_POST_GRAFT='exit 4'
      When run reconcile domain
      The status should equal 4
      The output should include 'Reconciling'
      Assert [ "$(ran)" = 0 ]
      Assert not_called 'defaults import'
    End

    It 'does not run for a domain whose import failed'
      format=plist
      target=com.example.app
      export STUB_IMPORT=fail
      When run reconcile domain
      The status should equal 1
      The output should include 'Reconciling'
      The stderr should equal 'stub: import failed'
      Assert [ "$(ran)" = 0 ]
    End

    It 'runs before the apps are relaunched'
      restartIfChanged=(com.example.App)
      export RECONCILER_POST_GRAFT='exit 4'
      When run reconcile darwinFile
      The status should equal 4
      The output should include 'Reconciling'
      Assert [ "$(grep -n '^reload$' "$CALLS" | cut -d: -f1)" -lt "$(grep -n 'running-apps relaunch' "$CALLS" | cut -d: -f1)" ]
    End
  End

  It 'fails an entry whose BASE cannot be recorded'
    baseRecord=/record
    tool config-graft-base <<<'exit 6'
    When run reconcile linuxFile link
    The status should equal 6
    The output should include 'Reconciling'
  End

  # Every probe holds its own copy of the driver's phase header, which kcov
  # counts file by file.
  Describe "the phase header under CONFIG_GRAFT_DEBUG"
    Parameters
      file
      domain
      directory
      linuxFile
      unit
      darwinFile
    End

    It "names each of the $1 entry's phases before it runs"
      real_desired
      export CONFIG_GRAFT_DEBUG=1
      When run reconcile "$1"
      The status should be success
      The line 1 of output should equal 'config-graft: running guard'
      The output should include 'config-graft: running checkTarget'
      The output should include 'config-graft: running graft'
    End
  End

  It "writes a file entry's missing target as a first apply, with the flags"
    configGraftArgs=(--follow-symlinks '--merge-key=my servers=name')
    When run reconcile file
    The status should be success
    The output should equal 'config-graft: Reconciling managed json file app.json'
    Assert called_exactly 'config-graft json app.json /desired.json  --follow-symlinks --merge-key=my servers=name'
    The contents of file app.json should equal /desired.json
  End

  It "merges a file entry's target with content without createIfMissing"
    echo app >app.json
    createIfMissing=
    When run reconcile file
    The status should be success
    The output should include 'Reconciling'
    Assert called 'config-graft json app.json'
  End

  Describe "a file entry's missing or empty target"
    Parameters
      file missing
      file empty
      darwinFile missing
    End

    It "is left alone by the $1 entry without createIfMissing when $2"
      [ "$2" = empty ] && : >app.json
      createIfMissing=
      When run reconcile "$1"
      The status should be success
      The output should equal "$(printf '%s\n' \
        'config-graft: Reconciling managed json file app.json' \
        'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
      Assert not_called 'config-graft '
    End
  End

  It "grafts a file entry through the decode and encode programs"
    configGraftArgs=(--merge-key=name)
    decodeEncodeFlags=(--decode /bin/decode --encode /bin/encode)
    applied
    When run reconcile linuxFile link
    The status should be success
    The output should include 'Reconciling'
    Assert called_exactly 'config-graft json app.json /desired.json link/base --merge-key=name --decode /bin/decode --encode /bin/encode'
  End

  It "leaves a file entry's missing target alone without createIfMissing, on Linux too"
    createIfMissing=
    When run reconcile linuxFile
    The status should be success
    The output should equal "$(printf '%s\n' \
      'config-graft: Reconciling managed json file app.json' \
      'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
    Assert not_called 'config-graft '
  End

  It "words a dry run as its dryRunPrefix says"
    applied
    baseRecord=/record
    When run reconcile linuxFile link --dry-run
    The status should be success
    The line 1 of output should equal 'config-graft: Reconciling managed json file app.json'
    The line 2 of output should equal 'config-graft: would run config-graft json app.json /desired.json link/base'
    The line 3 of output should equal 'config-graft: would run config-graft-base record --link link --base /record'
    The line 4 of output should equal 'config-graft: Would run reloadPhase for app.json'
    The lines of output should equal 4
    Assert not_called 'config-graft '
  End

  Describe "a unit entry's phases"
    # DESIRED, and the record of one in the store or, with `outside`, not in it.
    unit_entry() {
      real_desired
      basePath=$work/runtime/json/app.json
      baseRecord=$work/record
      mkdir record
      echo desired >record/base
    }
    BeforeEach 'unit_entry'

    outside() { rm record/base; }

    # Makes `basePath`, what a merge of a DESIRED outside the store left.
    recorded_outside() {
      mkdir -p "$(dirname "$basePath")"
      echo old >"$basePath"
    }

    mode_of() { stat -c %a "$1" 2>/dev/null || stat -f %Lp "$1"; }

    no_copies() { [ -z "$(find "$work" -name 'copy*')" ]; }

    It 'merges copies of DESIRED and BASE that only the user of the service can read, and removes them'
      applied
      export RECONCILER_POST_GRAFT='stat -c "%a %u %g" -- "$desired" "$base" >modes; cat -- "$desired" "$base" >copied'
      When run reconcile unit link
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called_exactly "config-graft json app.json $work/copy-desired $work/copy-base"
      The contents of file modes should equal "$(printf '%s\n' "400 $ids" "400 $ids")"
      The contents of file copied should equal "$(printf '%s\n' desired last)"
      Assert no_copies
    End

    It 'creates files private'
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert test "$(mode_of app.json)" = 600
    End

    It 'removes its copies when the merge fails, and records nothing'
      outside
      applied_outside
      recorded_outside
      export STUB_FAILS=$work/copy-desired
      When run reconcile unit link
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      The contents of file "$basePath" should equal old
      Assert not_called config-graft-base
      Assert no_copies
    End

    Describe 'who runs config-graft'
      # `SupplementaryGroups`, what the group database says, and what setpriv is
      # given beside the primary group.
      Parameters
        'its primary group' '' '' ''
        'the groups of SupplementaryGroups' '7 8' '' ',7,8'
        'the groups the database gives it' '7' '21 22' ',21,22,7'
      End

      It "is the user of the service, with $1 and no capability"
        STUB_SERVICE=$(service app "${ids% *}" "${ids#* }" "$2")
        STUB_GROUPS=$3
        When run reconcile unit link
        The status should be success
        The output should include 'Reconciling'
        Assert called_exactly "systemctl show -p User,UID,GID,SupplementaryGroups app.service"
        Assert called_exactly "setpriv --reuid ${ids% *} --regid ${ids#* } --groups ${ids#* }$4 --inh-caps=-all --ambient-caps=-all --bounding-set=-all --no-new-privs -- env config-graft json app.json $work/copy-desired "
      End
    End

    # As for a `DynamicUser` when a mount of the service hides /run.
    It 'asks for the groups of a user the database has no entry for by the name systemd has'
      STUB_USER=
      STUB_GROUPS=21
      STUB_SERVICE=$(service dynamic "${ids% *}" "${ids#* }" 7)
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert called_exactly 'getent initgroups dynamic'
      Assert called "setpriv --reuid ${ids% *} --regid ${ids#* } --groups ${ids#* },21,7 "
    End

    It "runs a hook's command as the user of the service"
      export RECONCILER_POST_GRAFT='run asServiceUser touch -- "$target.touched"'
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert called '--no-new-privs -- touch -- app.json.touched'
      Assert test -e app.json.touched
    End

    Describe 'a service that runs as root'
      Parameters
        'no User=' '' '[not set]' '[not set]'
        'User=root' root 0 0
      End

      It "merges copies only root can read, as no other user, with $1"
        applied
        STUB_SERVICE=$(service "$2" "$3" "$4")
        export RECONCILER_POST_GRAFT='stat -c "%a %u %g" -- "$desired" "$base" >modes'
        When run reconcile unit link
        The status should be success
        The output should include 'Reconciling'
        Assert called_exactly "config-graft json app.json $work/copy-desired $work/copy-base"
        The contents of file modes should equal "$(printf '%s\n' "400 $ids" "400 $ids")"
        Assert not_called setpriv
        Assert no_copies
      End
    End

    Describe 'a service that runs as root in groups of its own'
      # Its `User=`, UID, GID and `SupplementaryGroups`, and what setpriv is given.
      Parameters
        'Group= alone' '' '[not set]' 5 '' '--regid 5 --groups 5'
        'Group= and SupplementaryGroups=' '' '[not set]' 5 '7 8' '--regid 5 --groups 5,7,8'
        'SupplementaryGroups= alone' '' '[not set]' '[not set]' 7 '--regid 0 --groups 0,7'
        'User=root and Group=' root 0 5 7 '--regid 5 --groups 5,21,7'
        'User=root and SupplementaryGroups=' root 0 0 7 '--regid 0 --groups 0,7'
      End

      It "merges as root with them, given $1"
        STUB_SERVICE=$(service "$2" "$3" "$4" "$5")
        STUB_USER=root STUB_GROUPS=21
        When run reconcile unit link
        The status should be success
        The output should include 'Reconciling'
        Assert called_exactly "setpriv $6 -- env config-graft json app.json $work/copy-desired "
      End
    End

    It 'records what it merged when DESIRED changes meanwhile, as root too'
      outside
      STUB_SERVICE='User='
      export RECONCILER_POST_GRAFT='echo changed >desired.json'
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      The contents of file "$basePath" should equal desired
    End

    Describe 'a service whose user systemd cannot say'
      Parameters
        'no ids' 'User=ghost'
        'no group' "$(printf '%s\n' 'User=ghost' 'UID=1234' 'GID=[not set]')"
        'nothing' 'Other='
        'no property' 'Running in chroot, ignoring command'
      End

      It "fails its start, given $1"
        STUB_SERVICE=$2
        When run reconcile unit link
        The status should equal 1
        The stderr should equal 'config-graft: warning: Cannot merge app.json at the start of app: systemd has no user and group for the service'
        Assert not_called 'config-graft '
        Assert no_copies
      End
    End

    It 'goes by the properties among what else systemctl prints'
      STUB_SERVICE=$(printf '%s\n' 'a warning' '=odd' "$STUB_SERVICE")
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert called "setpriv --reuid ${ids% *} --regid ${ids#* } --groups ${ids#* } "
    End

    It 'fails when systemd does not answer'
      STUB_SERVICE=
      When run reconcile unit link
      The status should equal 1
      The stderr should equal 'config-graft: warning: Cannot merge app.json at the start of app: systemctl cannot ask systemd for its user, as when a mount of the service hides /run'
      Assert not_called 'config-graft '
    End

    Describe 'a group database that fails'
      Parameters
        passwd 'the user'
        initgroups 'the groups of the user'
      End

      It "fails the start for getent $1"
        export STUB_GETENT_FAILS=$1
        tool getent <<'STUB'
[ "$1" != "$STUB_GETENT_FAILS" ] || exit 1
echo "$STUB_USER:x:$2:1::/:/bin/sh"
STUB
        When run reconcile unit link
        The status should equal 1
        The stderr should equal "config-graft: warning: Cannot merge app.json at the start of app: getent cannot look up $2 ${ids% *}"
        Assert not_called 'config-graft '
      End
    End

    Describe 'a mount of the service'
      # `$work` with no symlink in it, as the messages name it, and a view of the
      # host, `host`, that holds it but none of its neighbours.
      host_view() {
        real=$(realpath "$work")
        hostRoot=$real/host
        mkdir -p "$hostRoot${real%/*}"
        ln -s "$real" "$hostRoot$real"
        neighbour=${real%/*}/neighbour
        rm -rf "$neighbour"
      }
      BeforeEach 'host_view'

      # What a start that fails before anything else says, given what the mount does.
      refusal() {
        echo "config-graft: warning: Cannot merge app.json at the start of app: a mount of the service $1"
      }

      It 'that hides nothing the merge records in is fine'
        outside
        When run reconcile unit link
        The status should be success
        The output should include 'Reconciling'
        The contents of file "$basePath" should equal desired
      End

      It 'that hides /proc fails the start'
        hostRoot=$real/nowhere
        When run reconcile unit link
        The status should equal 1
        The stderr should equal "$(refusal 'hides /proc, which the merge needs')"
        Assert test ! -s "$CALLS"
      End

      It "that hides the link's directory fails the start, which has made it"
        When run reconcile unit "$neighbour/json/link"
        The status should equal 1
        The stderr should equal "$(refusal "hides $neighbour/json, where the merge records what it applied")"
        Assert test ! -s "$CALLS"
        Assert test "$(mode_of "$neighbour/json")" = 755
      End

      It "that hides basePath's directory fails the start of an entry with a DESIRED outside the store"
        outside
        basePath=$neighbour/json/app.json
        When run reconcile unit link
        The status should equal 1
        The stderr should equal "$(refusal "hides $neighbour/json, where the merge records what it applied")"
        Assert test ! -s "$CALLS"
        Assert test "$(mode_of "$neighbour/json")" = 700
      End

      It "that hides basePath's directory is fine for a DESIRED in the store"
        basePath=$neighbour/json/app.json
        When run reconcile unit link
        The status should be success
        The output should include 'Reconciling'
        Assert test ! -e "$neighbour"
      End

      It "that hides basePath's directory fails the start of an entry that leaves a DESIRED outside the store"
        applied_outside
        basePath=$neighbour/json/app.json
        When run reconcile unit link
        The status should equal 1
        The stderr should equal "$(refusal "hides $neighbour/json, where the merge records what it applied")"
        Assert test ! -s "$CALLS"
      End

      It "that hides basePath's directory is fine once another target got a DESIRED outside the store"
        applied_outside elsewhere.json
        basePath=$neighbour/json/app.json
        When run reconcile unit link
        The status should be success
        The output should include 'Starting fresh on app.json'
        Assert test ! -e "$neighbour"
      End

      It 'is not blamed for a directory that cannot be made'
        ln -s "$real/gone" links
        When run reconcile unit links/json/link
        The status should equal 1
        The stderr should include 'mkdir: '
        The stderr should include "Cannot merge app.json at the start of app: $real/gone/json, where the merge records what it applied, could not be made"
        The stderr should not include 'a mount'
        Assert test ! -s "$CALLS"
      End

      # A symlink's absolute target is looked up in the step's view, below `hostRoot` too.
      It 'that hides where a symlink leads fails the start'
        mkdir "$neighbour"
        ln -s "$neighbour" links
        When run reconcile unit links/link
        The status should equal 1
        The stderr should equal "$(refusal "hides $neighbour, where the merge records what it applied")"
        Assert test ! -s "$CALLS"
      End

      Describe 'that is read-only'
        read_only() {
          mkdir read-only
          chmod 500 read-only
        }
        writable_again() { chmod 700 read-only; }
        BeforeEach 'read_only'
        AfterEach 'writable_again'
        Skip if 'root writes anywhere' [ "$(id -u)" = 0 ]

        It "fails the start when it holds the link"
          When run reconcile unit read-only/link
          The status should equal 1
          The stderr should equal "$(refusal "keeps the merge from writing in $real/read-only")"
          Assert test ! -s "$CALLS"
        End

        It "fails the start when it holds the link's missing directory"
          When run reconcile unit read-only/json/link
          The status should equal 1
          The stderr should include 'Permission denied'
          The stderr should include "$real/read-only/json, where the merge records what it applied, could not be made"
          Assert test ! -s "$CALLS"
        End

        It "fails the start when it holds the copies"
          privateCopy=$real/read-only/copy
          When run reconcile unit link
          The status should equal 1
          The stderr should equal "$(refusal "keeps the merge from writing in $real/read-only")"
          Assert test ! -s "$CALLS"
        End
      End
    End

    # What a start whose last step fails leaves for the next one.
    Describe 'whose record fails'
      BeforeEach 'recorded_outside'
      BeforeEach 'fails_to_record'
      fails_to_record() { tool config-graft-base <<<'exit 6'; }

      It 'fails the start, and keeps the basePath a DESIRED in the store replaces'
        applied_outside
        When run reconcile unit link
        The status should equal 6
        The output should include 'Reconciling'
        The contents of file "$basePath" should equal old
        Assert test -L link
      End

      It 'has replaced basePath for a DESIRED outside the store, under a link that stands for it'
        outside
        applied_outside
        When run reconcile unit link
        The status should equal 6
        The output should include 'Reconciling'
        The contents of file "$basePath" should equal desired
        Assert test -L link
      End

      It 'leaves no link that takes the new basePath for what another target got'
        outside
        applied_outside elsewhere.json
        When run reconcile unit link
        The status should equal 6
        The output should include 'Starting fresh on app.json'
        The contents of file "$basePath" should equal desired
        Assert test ! -L link
      End
    End

    It 'leaves a missing target alone without createIfMissing, and records nothing'
      createIfMissing=
      When run reconcile unit link
      The status should be success
      The output should equal "$(printf '%s\n' \
        'config-graft: Reconciling managed json file app.json' \
        'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
      Assert not_called config-graft-base
      Assert no_copies
    End

    It 'records a DESIRED in the store, and drops the basePath an earlier one left'
      applied_outside
      recorded_outside
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert called_exactly "config-graft-base record --link link --base $work/record"
      Assert test ! -e "$basePath"
    End

    It 'keeps a DESIRED outside the store at basePath, which only root can read'
      outside
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert called_exactly "config-graft-base record --link link --base $work/record"
      The contents of file "$basePath" should equal desired
      Assert test "$(mode_of "$basePath")" = 600
      Assert test "$(mode_of runtime)" = 700
      Assert test "$(ls -A runtime/json)" = app.json
    End

    It 'merges against the basePath its link says it last recorded, and replaces it'
      outside
      applied_outside
      recorded_outside
      export RECONCILER_POST_GRAFT='cat -- "$base" >was'
      When run reconcile unit link
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called_exactly "config-graft json app.json $work/copy-desired $work/copy-base"
      The contents of file was should equal old
      The contents of file "$basePath" should equal desired
    End

    Describe 'with a basePath that is not the last BASE recorded'
      Parameters
        'a link that holds BASE' applied last
        'a link for another target' 'applied_outside elsewhere.json' ''
        'no link' true ''
      End

      It "goes by $1"
        $2
        outside
        recorded_outside
        export RECONCILER_POST_GRAFT='if [[ -n $base ]]; then cat -- "$base"; fi >was'
        When run reconcile unit link
        The status should be success
        The output should include 'Reconciling'
        The contents of file was should equal "$3"
        The contents of file "$basePath" should equal desired
      End
    End

    It 'says it prunes nothing when the basePath its link stands for is gone'
      applied_outside
      When run reconcile unit link
      The status should be success
      The output should include 'Pruning nothing from app.json: what was last applied came from outside the Nix store'
      Assert called_exactly "config-graft json app.json $work/copy-desired "
    End

    It 'gives way to a BASE a hook set, as a copy'
      applied_outside
      recorded_outside
      echo hook >other-base.json
      export RECONCILER_PRE_GUARD='base=$PWD/other-base.json'
      export RECONCILER_POST_GRAFT='cat -- "$base" >was'
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      The contents of file was should equal hook
    End

    It "takes no BASE from another target's link"
      applied elsewhere.json
      When run reconcile unit link
      The status should be success
      The output should include 'Starting fresh on app.json: this entry last applied to elsewhere.json'
      Assert called_exactly "config-graft json app.json $work/copy-desired "
    End

    It "warns when what its link points at is gone"
      ln -s collected link
      recorded_outside
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      The stderr should include 'Pruning nothing from app.json'
    End

    It 'prints a dry run, which asks for no user, copies nothing and touches no BASE'
      outside
      applied_outside
      recorded_outside
      hostRoot=$work/nowhere
      When run reconcile unit link --dry-run
      The status should be success
      The line 2 of output should equal "config-graft json app.json $work/desired.json $basePath"
      The output should include "config-graft-base record --link link --base $work/record"
      Assert test ! -s "$CALLS"
      The contents of file "$basePath" should equal old
      Assert no_copies
    End

    It 'keeps the old BASE when DESIRED cannot be read'
      outside
      applied_outside
      recorded_outside
      rm desired.json
      When run reconcile unit link
      The status should equal 1
      The stderr should include 'desired.json'
      The contents of file "$basePath" should equal old
      Assert no_copies
    End
  End

  # A `cfprefsdDomain` entry's attributes, over `setup`'s.
  setup_domain() {
    format=plist
    target=com.example.app
    desired=/desired.plist
  }

  Describe "a cfprefsdDomain entry's good export"
    BeforeEach 'setup_domain'

    It 'is grafted as binary and imported, and removed once it exits'
      applied
      configGraftArgs=(--merge-key=name)
      When run reconcile domain link
      The status should be success
      The output should equal 'config-graft: Reconciling managed plist domain com.example.app'
      Assert called "defaults export com.example.app "
      Assert called '/desired.plist link/base --plist-format binary --merge-key=name'
      Assert called 'defaults import com.example.app '
      Assert test ! -e "$(grep -o 'defaults export com.example.app [^ ]*' "$CALLS" | cut -d' ' -f4)"
    End
  End

  Describe "a cfprefsdDomain entry's unusable export"
    BeforeEach 'setup_domain'

    Parameters
      'fails' fail 'defaults export failed'
      'writes nothing' empty 'defaults export wrote nothing'
    End

    It "skips the domain, with success, when the export $1"
      export STUB_EXPORT=$2
      When run reconcile domain
      The status should be success
      The output should include 'Reconciling'
      The stderr should include "warning: Skipping plist domain com.example.app: $3"
      Assert not_called 'config-graft '
      Assert not_called 'defaults import'
    End
  End

  Describe "a cfprefsdDomain entry's failures and createIfMissing"
    BeforeEach 'setup_domain'

    It 'never imports after a failed graft, and fails'
      export STUB_FAILS=/desired.plist
      When run reconcile domain
      The status should equal 1
      The output should include 'Reconciling'
      The stderr should include 'warning: Skipping plist domain com.example.app: config-graft failed'
      Assert not_called 'defaults import'
    End

    It 'fails when the import fails'
      export STUB_IMPORT=fail
      When run reconcile domain
      The status should equal 1
      The output should include 'Reconciling'
      The stderr should equal 'stub: import failed'
    End

    It 'leaves a domain that does not exist alone without createIfMissing'
      createIfMissing=
      export STUB_READ=1
      When run reconcile domain
      The status should be success
      The output should include 'Leaving plist domain com.example.app alone: it does not exist'
      Assert not_called 'defaults export'
    End

    It 'reconciles a domain that exists without createIfMissing'
      createIfMissing=
      When run reconcile domain
      The status should be success
      The output should include 'Reconciling'
      Assert called 'defaults read com.example.app'
      Assert called 'defaults import'
    End

    It 'exports on a dry run, and prints the graft and the import'
      When run reconcile domain "" --dry-run
      The status should be success
      The line 2 of output should start with "config-graft plist "
      The line 3 of output should start with "defaults import com.example.app "
      Assert called 'defaults export'
      Assert not_called 'config-graft '
      Assert not_called 'defaults import'
    End
  End

  Describe "a directory entry's phases"
    setup_directory() {
      format=directory
      target=tree
      desired=/desired-tree
    }
    BeforeEach 'setup_directory'

    It 'reconciles the tree, flags first'
      applied
      configGraftArgs=(--manage-root --xattrs safe)
      When run reconcile directory link
      The status should be success
      The output should equal 'config-graft: Reconciling managed directory tree tree'
      Assert called 'config-graft directory --manage-root --xattrs safe tree /desired-tree link/base'
    End

    It 'removes what was applied from a directory when removing'
      applied
      mkdir tree
      removing=1
      When run reconcile directory link
      The status should be success
      The output should equal 'config-graft: Removing what was last applied to managed directory tree tree'
      Assert called 'config-graft directory tree /desired-tree link/base'
    End

    It 'prints the graft on a dry run'
      applied
      When run reconcile directory link --dry-run
      The status should be success
      The line 2 of output should equal "config-graft directory tree /desired-tree link/base"
      Assert not_called 'config-graft '
    End

    It 'leaves a target that is not a directory alone when removing'
      echo file >tree
      removing=1
      When run reconcile directory link
      The status should be success
      The output should include 'Nothing to remove from tree: it is not a directory'
      Assert not_called 'config-graft '
    End
  End

  Describe 'bin/decode and bin/encode'
    # A program run outside `bin/reconcile`, which exports `desired`.
    outside_reconcile() { unset desired; }
    BeforeEach 'outside_reconcile'

    tell() {
      CONFIG_GRAFT_HOOK=$1 CONFIG_GRAFT_FORMAT=json CONFIG_GRAFT_TARGET=app.json \
        CONFIG_GRAFT_TARGET_RESOLVED=/real/app.json CONFIG_GRAFT_FIRST_APPLY=$2 \
        CONFIG_GRAFT_ORIGINAL=$work/original "$programs/bin/$1"
    }

    It 'decodes the original into $out and prints it, its own output on stderr'
      printf 'wrapped:{"a": 1}' >original
      When run tell decode 0
      The status should be success
      The output should equal '{"a": 1}'
      The stderr should equal "decode format=json target=$work/app.json resolved=/real/app.json first=0 desired="
    End

    It 'prints nothing when the phases write no $out'
      : >original
      When run tell decode 1
      The status should be success
      The output should equal ''
      The stderr should include 'first=1'
    End

    It 'sees the variables bin/reconcile exports'
      printf 'wrapped:{}' >original
      export desired=/desired.json
      When run tell decode 0
      The status should be success
      The output should equal '{}'
      The stderr should include 'desired=/desired.json'
    End

    It 'encodes stdin into $out beside the original, in a private directory it removes'
      printf 'as read' >original
      Data '{"a": 1}'
      When run tell encode 0
      The status should be success
      The output should equal 'wrapped:{"a": 1}'
      The stderr should start with 'encode in '
      The stderr should end with 'original=as read'
      Assert test ! -e "$(printf '%s' "$(tell encode 0 2>&1 >/dev/null <<<x)" | cut -d' ' -f3)"
    End

    It 'fails when a phase fails'
      : >original
      Data 'fail'
      When run tell encode 0
      The status should equal 3
      The stderr should start with 'encode in '
    End
  End
End
