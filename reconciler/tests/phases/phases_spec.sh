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
  # target, or fails for the DESIRED named by $STUB_FAILS. A stub systemctl
  # prints $STUB_STATE (if any) and exits $STUB_STATUS. A stub defaults answers
  # `read` with $STUB_READ, and `export` as $STUB_EXPORT says (fail, empty or
  # good), and fails `import` when $STUB_IMPORT is `fail`. A stub guard exits
  # $STUB_SKIP for `skip`, writes an app to the quit list and exits $STUB_QUIT for
  # `quit`, and exits $STUB_RELAUNCH for `relaunch`. pgrep is only ever named.
  setup() {
    work="$SHELLSPEC_TMPBASE/work"
    rm -rf "$work"
    mkdir -p "$work/bin"
    cd "$work" || return
    export CALLS=$work/calls.log
    : >"$CALLS"
    export PATH="$work/bin:$SPEC_BASE_PATH"
    export STUB_STATUS=0 STUB_READ=0 STUB_EXPORT=good STUB_IMPORT=ok
    export STUB_SKIP=0 STUB_QUIT=0 STUB_RELAUNCH=0
    unset STUB_FAILS STUB_STATE CREDENTIALS_DIRECTORY RECONCILER_PRE_GUARD
    tool config-graft <<'STUB'
if [ "$3" = "${STUB_FAILS:-}" ]; then
  echo "stub: refused $2" >&2
  exit 3
fi
if [ "$1" != directory ]; then echo "$3" >> "$2"; fi
STUB
    tool systemctl <<'STUB'
echo "Running in chroot, ignoring command 'is-active'" >&2
[ -z "${STUB_STATE:-}" ] || echo "$STUB_STATE"
exit "$STUB_STATUS"
STUB
    tool defaults <<'STUB'
case $1:$STUB_EXPORT in
  read:*) exit "$STUB_READ" ;;
  export:fail) echo "stub: export failed" >&2; exit 1 ;;
  export:empty) : > "$3" ;;
  export:good) echo exported > "$3" ;;
  import:*) [ "$STUB_IMPORT" = ok ] || { echo "stub: import failed" >&2; exit 1; } ;;
esac
STUB
    tool config-graft-while-running <<'STUB'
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
    format=json
    target=app.json
    desired=/desired.json
    createIfMissing=1
    removing=
    unit=app
    basePath=
    baseRecord=
    appliedMarker=
    credentialId=
    quitTimeout=10
    asUser=
    pgrepNameLimit=
    configGraftArgs=()
    whileRunningSkip=()
    whileRunningRestart=()
    decodeEncodeFlags=()
  }
  BeforeEach 'setup'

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

  # Runs a probe's own `bin/reconcile` with `$@` (the BASE link, then `--dry-run`),
  # its `preSetup` sourcing the attributes the example set.
  reconcile() {
    probe=$1
    shift
    declare -p format target desired createIfMissing removing unit basePath \
      baseRecord appliedMarker credentialId quitTimeout asUser pgrepNameLimit configGraftArgs \
      whileRunningSkip whileRunningRestart decodeEncodeFlags >"$work/attrs.sh"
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
      The lines of output should equal 3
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

    It 'refuses a start path outside a unit'
      credentialId=config-graft-json-x
      When run reconcile startPath
      The status should equal 2
      The stderr should include 'CREDENTIALS_DIRECTORY is not set'
      Assert not_called 'config-graft '
    End

    It 'takes DESIRED from its credential, and creates files private'
      credentialId=config-graft-json-x
      basePath=$work/.app.json.base
      export CREDENTIALS_DIRECTORY=$work/creds
      mkdir creds
      echo desired >creds/config-graft-json-x
      When run reconcile startPath
      The status should be success
      The output should include 'Reconciling managed json file app.json'
      Assert called_exactly "config-graft json app.json $work/creds/config-graft-json-x "
      The contents of file .app.json.base should equal desired
      Assert test "$(stat -c %a app.json 2>/dev/null || stat -f %Lp app.json)" = 600
    End

    It "starts a start path's phases with setup, runs no guard, and names each phase under CONFIG_GRAFT_DEBUG"
      export CONFIG_GRAFT_DEBUG=1
      credentialId=config-graft-json-x
      basePath=$work/.app.json.base
      export CREDENTIALS_DIRECTORY=$work/creds
      mkdir creds
      echo desired >creds/config-graft-json-x
      When run reconcile startPath
      The status should be success
      The line 1 of output should equal 'config-graft: running setup'
      The line 2 of output should equal 'config-graft: running checkTarget'
      The output should include 'config-graft: running record'
      The output should not include 'config-graft: running guard'
      The output should not include 'config-graft: running checkUnit'
    End

    It 'removes the quit list once it exits'
      whileRunningRestart=(com.example.App)
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      Assert test ! -e "$(grep -o -- '--quit-list [^ ]*' "$CALLS" | head -n 1 | cut -d' ' -f2)"
    End
  End

  Describe 'guardPhase, and on Darwin quitPhase and releasePhase'
    It 'looks for no process and quits nothing without whileRunning'
      When run reconcile file
      The status should be success
      The output should include 'Reconciling'
      Assert not_called config-graft-while-running
    End

    It 'reconciles while no listed process runs'
      whileRunningSkip=('Other App' MeetingBar)
      When run reconcile file
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft-while-running skip --entry app.json --pgrep $work/bin/pgrep -- Other App MeetingBar"
      Assert called 'config-graft json'
    End

    It 'cuts names on a platform with a name limit'
      whileRunningSkip=(MeetingBar)
      pgrepNameLimit=15
      When run reconcile unitFile
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft-while-running skip --entry app.json --pgrep $work/bin/pgrep --name-limit 15 -- MeetingBar"
    End

    It 'skips the entry, with success, while one runs'
      whileRunningSkip=(MeetingBar)
      export STUB_SKIP=1
      When run reconcile file
      The status should be success
      Assert not_called 'config-graft '
    End

    It "fails the entry on the guard's own failure"
      whileRunningSkip=(MeetingBar)
      export STUB_SKIP=2
      When run reconcile file
      The status should equal 2
      Assert not_called 'config-graft '
    End

    It 'quits the listed apps, reconciles, and relaunches them'
      whileRunningRestart=(com.example.App com.example.Other)
      quitTimeout=5
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft-while-running quit --entry app.json --quit-timeout 5 --quit-list "
      Assert called '-- com.example.App com.example.Other'
      Assert called 'config-graft json'
      Assert called "config-graft-while-running relaunch --entry app.json --quit-list "
    End

    It 'quits and relaunches as asUser, and quits nothing on a dry run'
      whileRunningRestart=(com.example.App)
      asUser=alice
      When run reconcile darwinFile "" --dry-run
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft-while-running quit --entry app.json --as-user alice --quit-timeout 10 --quit-list "
      Assert called ' --dry-run -- com.example.App'
      Assert called "config-graft-while-running relaunch --entry app.json --as-user alice --quit-list "
    End

    It 'skips the entry when a quit blocks it, and still relaunches'
      whileRunningRestart=(com.example.App)
      export STUB_QUIT=1
      When run reconcile darwinFile
      The status should be success
      Assert not_called 'config-graft '
      Assert called 'config-graft-while-running relaunch'
    End

    It 'fails the entry when a quit fails, after the relaunch'
      whileRunningRestart=(com.example.App)
      export STUB_QUIT=4
      When run reconcile darwinFile
      The status should equal 4
      Assert not_called 'config-graft '
      Assert called 'config-graft-while-running relaunch'
    End

    It 'relaunches after a failed graft, and fails with the graft'
      whileRunningRestart=(com.example.App)
      export STUB_FAILS=/desired.json
      When run reconcile darwinFile
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert called 'config-graft-while-running relaunch'
    End

    It 'fails an entry whose relaunch fails'
      whileRunningRestart=(com.example.App)
      export STUB_RELAUNCH=5
      When run reconcile darwinFile
      The status should equal 5
      The output should include 'Reconciling'
    End

    It "keeps a failed graft's status when the relaunch after it fails too"
      whileRunningRestart=(com.example.App)
      export STUB_FAILS=/desired.json STUB_RELAUNCH=5
      When run reconcile darwinFile
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert called 'config-graft-while-running relaunch'
    End

    It 'names the relaunch under CONFIG_GRAFT_DEBUG, as the failure hook after a failed graft'
      export CONFIG_GRAFT_DEBUG=1 STUB_FAILS=/desired.json
      When run reconcile darwinFile
      The status should equal 3
      The line 1 of output should equal 'config-graft: running setup'
      The output should include 'config-graft: running graft'
      The output should end with 'config-graft: running release'
      The stderr should equal 'stub: refused app.json'
    End
  End

  # Every probe holds its own copy of the guard, which kcov counts file by file.
  Describe "another probe's guardPhase"
    Parameters
      domain
      directory
      unitFile
      darwinFile
    End

    It "runs the $1 entry's guard before the merge"
      whileRunningSkip=(MeetingBar)
      When run reconcile "$1"
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft-while-running skip'
    End

    It "skips the $1 entry, with success, while a process runs"
      whileRunningSkip=(MeetingBar)
      export STUB_SKIP=1
      When run reconcile "$1"
      The status should be success
      Assert not_called 'config-graft '
    End

    It "fails the $1 entry on the guard's own failure"
      whileRunningSkip=(MeetingBar)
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
      unitFile --dry-run
      darwinFile --dry-run
      startPath --dry-run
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
      unitFile ''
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

    It "record nothing for the $1 entry without a link, or a DESIRED in the store"
      When run reconcile "$1"
      The status should be success
      The output should include 'Reconciling'
      Assert not_called config-graft-base
    End

    It "record nothing for the $1 entry when it is skipped"
      baseRecord=/record
      whileRunningSkip=(MeetingBar)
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

  It 'fails an entry whose BASE cannot be recorded'
    baseRecord=/record
    tool config-graft-base <<<'exit 6'
    When run reconcile unitFile link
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
      unitFile
      darwinFile
    End

    It "names each of the $1 entry's phases before it runs"
      export CONFIG_GRAFT_DEBUG=1
      When run reconcile "$1"
      The status should be success
      The line 1 of output should equal 'config-graft: running setup'
      The line 2 of output should equal 'config-graft: running guard'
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

  Describe "a unit entry's running unit"
    Parameters
      active
      activating
      deactivating
      reloading
      refreshing
    End

    It "leaves the target alone while the unit is $1"
      export STUB_STATE=$1
      When run reconcile unitFile
      The status should be success
      The output should equal 'config-graft: Leaving app.json alone: app is running, and this entry did not change'
      Assert called 'systemctl is-active app.service'
      Assert not_called 'config-graft '
    End
  End

  # Makes `record`, what a unit entry records: `$1`, for the example's target.
  recording() {
    mkdir record
    echo "$1" >record/base
    echo "$target" >record/target
    baseRecord=$work/record
    export STUB_STATE=active
  }

  Describe "a running unit's entry that was not applied"
    not_applied='config-graft: warning: Leaving app.json alone: app is running, so this entry is still not applied. Stop app and switch again to apply it.'

    It 'warns when the link holds something else'
      applied
      recording new
      When run reconcile unitFile link
      The status should be success
      The stderr should equal "$not_applied"
      Assert not_called 'config-graft '
    End

    It 'warns when the link is for another target'
      applied elsewhere.json
      recording last
      When run reconcile unitFile link
      The status should be success
      The stderr should equal "$not_applied"
    End

    It 'warns when there is no link'
      recording new
      When run reconcile unitFile link
      The status should be success
      The stderr should equal "$not_applied"
    End

    It 'says on a dry run when a switch applies it'
      applied
      recording new
      When run reconcile unitFile link --dry-run
      The status should be success
      The output should equal 'config-graft: Leaving app.json alone: app is running, and this entry is not applied yet. A switch stops app first if the entry changed; otherwise stop it before you switch.'
    End
  End

  Describe "a running unit's entry that needs no warning"
    unchanged='config-graft: Leaving app.json alone: app is running, and this entry did not change'

    It 'has the same contents recorded, under another store path'
      applied
      recording last
      When run reconcile unitFile link
      The status should be success
      The output should equal "$unchanged"
    End

    It 'has a DESIRED outside the store, which no link records'
      applied
      export STUB_STATE=active
      When run reconcile unitFile link
      The status should be success
      The output should equal "$unchanged"
    End

    It 'is given no link'
      recording new
      When run reconcile unitFile
      The status should be success
      The output should equal "$unchanged"
    End

    It 'has a missing target that is the app to create'
      createIfMissing=
      recording new
      When run reconcile unitFile link
      The status should be success
      The output should equal "$unchanged"
    End
  End

  It 'says on a dry run that a switch stops a running unit first'
    export STUB_STATE=active
    When run reconcile unitFile link --dry-run
    The status should be success
    The output should equal 'config-graft: Leaving app.json alone: app is running; a switch stops it first if this entry changed'
    Assert not_called 'config-graft '
  End

  # Never read as "not running": the merge would land under the running app.
  It 'fails a unit entry when systemctl is not on PATH'
    rm "$work/bin/systemctl"
    When run reconcile unitFile link
    The status should equal 1
    The stderr should include 'warning: Leaving app.json alone: systemctl is not on PATH, so whether app is running is unknown'
    Assert not_called 'config-graft '
  End

  Describe 'a stopped unit'
    Parameters
      'inactive' inactive 3
      'failed' failed 3
      "the initrd's silent chroot" '' 0
    End

    It "merges when systemctl reports $1"
      export STUB_STATE=$2 STUB_STATUS=$3
      When run reconcile unitFile
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called 'config-graft json app.json'
    End
  End

  Describe "a NixOS file entry's basePath"
    It "is BASE over the link's, and is deleted once the grafts succeed"
      applied
      echo last >.base
      basePath=.base
      baseRecord=/record
      When run reconcile unitFile link
      The status should be success
      The output should include 'Removed .base, the BASE left from its start path'
      Assert called 'config-graft json app.json /desired.json .base'
      Assert called 'config-graft-base record'
      Assert test ! -e .base
    End

    It 'is kept when the BASE it was merged against cannot be recorded'
      applied
      echo last >.base
      basePath=.base
      baseRecord=/record
      tool config-graft-base <<<'exit 6'
      When run reconcile unitFile link
      The status should equal 6
      The output should include 'Reconciling'
      Assert test -e .base
    End

    It 'is never followed when it is a symlink'
      applied
      echo last >elsewhere
      ln -s elsewhere .base
      basePath=.base
      baseRecord=/record
      When run reconcile unitFile link
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft json app.json /desired.json link/base'
      Assert test -L .base
    End

    It "leaves BASE to the link when it does not exist"
      applied
      basePath=.base
      baseRecord=/record
      When run reconcile unitFile link
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft json app.json /desired.json link/base'
    End

    It 'gives way to a BASE a hook set'
      echo last >.base
      basePath=.base
      baseRecord=/record
      export RECONCILER_PRE_GUARD='base=/other-base.json'
      When run reconcile unitFile link
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft json app.json /desired.json /other-base.json'
      Assert test -e .base
    End
  End

  It "grafts a unit entry through the decode and encode programs"
    configGraftArgs=(--merge-key=name)
    decodeEncodeFlags=(--decode /bin/decode --encode /bin/encode)
    applied
    When run reconcile unitFile link
    The status should be success
    The output should include 'Reconciling'
    Assert called_exactly 'config-graft json app.json /desired.json link/base --merge-key=name --decode /bin/decode --encode /bin/encode'
  End

  It "keeps a unit entry's leftover after a failed graft"
    echo last >.base
    basePath=.base
    baseRecord=/record
    export STUB_FAILS=/desired.json
    When run reconcile unitFile
    The status should equal 3
    The output should include 'Reconciling'
    The stderr should equal 'stub: refused app.json'
    Assert not_called config-graft-base
    Assert test -e .base
  End

  It "leaves a unit entry's missing target alone without createIfMissing"
    createIfMissing=
    When run reconcile unitFile
    The status should be success
    The output should equal "$(printf '%s\n' \
      'config-graft: Reconciling managed json file app.json' \
      'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
    Assert not_called 'config-graft '
  End

  It "says what a unit entry would do on a dry run, and keeps the leftover"
    echo last >.base
    basePath=.base
    baseRecord=/record
    When run reconcile unitFile link --dry-run
    The status should be success
    The line 1 of output should equal 'config-graft: Reconciling managed json file app.json'
    The line 2 of output should equal 'config-graft: would run config-graft json app.json /desired.json .base'
    The line 3 of output should equal 'config-graft: would run config-graft-base record --link link --base /record'
    The line 4 of output should equal 'config-graft: would run rm -f -- .base'
    The lines of output should equal 4
    Assert not_called 'config-graft '
    Assert test -e .base
  End

  # A start-path entry's credentials directory, holding DESIRED as `cred`, and
  # its `basePath`.
  credentials() {
    export CREDENTIALS_DIRECTORY=$work/creds
    credentialId=cred
    basePath=$work/.base
    appliedMarker=$work/.base.applied
    mkdir -p creds
  }

  Describe "a start-path entry's phases"
    BeforeEach 'credentials'

    It 'looks for no process and leaves a missing target alone without createIfMissing'
      whileRunningSkip=(MeetingBar)
      whileRunningRestart=(com.example.App)
      createIfMissing=
      When run reconcile startPath
      The status should be success
      The output should equal "$(printf '%s\n' \
        'config-graft: Reconciling managed json file app.json' \
        'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
      Assert not_called config-graft-while-running
      Assert test ! -e .base
      Assert test ! -e .base.applied
    End

    It 'merges against basePath and replaces it with a DESIRED outside the store'
      applied
      echo old >.base
      echo desired >creds/cred
      When run reconcile startPath
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called "config-graft json app.json $work/creds/cred $work/.base"
      The contents of file .base should equal desired
      Assert test ! -e .base.applied
    End

    It 'takes the link as BASE until basePath exists'
      applied
      echo desired >creds/cred
      When run reconcile startPath link
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called "config-graft json app.json $work/creds/cred link/base"
      The contents of file .base should equal desired
    End

    It "takes no BASE from another target's link"
      applied elsewhere.json
      echo desired >creds/cred
      When run reconcile startPath link
      The status should be success
      The output should include 'Starting fresh on app.json: this entry last applied to elsewhere.json'
      Assert called_exactly "config-graft json app.json $work/creds/cred "
    End

    It "warns when what its link points at is gone"
      ln -s collected link
      echo desired >creds/cred
      When run reconcile startPath link
      The status should be success
      The output should include 'Reconciling'
      The stderr should include 'Pruning nothing from app.json'
    End

    It 'marks a DESIRED in the store as applied, for the step that records it'
      applied
      baseRecord=/record
      echo desired >creds/cred
      When run reconcile startPath link
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called "config-graft json app.json $work/creds/cred link/base"
      Assert not_called config-graft-base
      Assert test ! -s .base.applied
      Assert test -e .base.applied
      Assert test ! -e .base
    End

    It 'takes a basePath as BASE for a DESIRED in the store, and leaves it to the step that records it'
      applied
      baseRecord=/record
      echo old >.base
      echo desired >creds/cred
      When run reconcile startPath link
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called "config-graft json app.json $work/creds/cred $work/.base"
      Assert test -e .base
      Assert test -e .base.applied
    End

    It 'clears the marker of an earlier start before it can skip or fail'
      baseRecord=/record
      : >.base.applied
      createIfMissing=
      When run reconcile startPath link
      The status should be success
      The output should include 'Leaving app.json alone'
      Assert test ! -e .base.applied
    End
  End

  Describe "a start-path entry's dry run"
    BeforeEach 'credentials'

    It 'prints the merge, and touches neither BASE nor the marker'
      echo desired >creds/cred
      : >.base.applied
      When run reconcile startPath "" --dry-run
      The status should be success
      The line 1 of output should equal "rm -f -- $work/.base.applied"
      The line 3 of output should equal "config-graft json app.json $work/creds/cred "
      Assert not_called 'config-graft '
      Assert test ! -e .base
      Assert test -e .base.applied
    End
  End

  Describe "a start-path entry's recordPhase at basePath"
    BeforeEach 'credentials'

    It 'keeps the old BASE when the merge fails'
      echo old >.base
      echo desired >creds/cred
      export STUB_FAILS=$work/creds/cred
      When run reconcile startPath
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      The contents of file .base should equal old
    End

    It 'keeps the old BASE, and no copy, when DESIRED cannot be copied'
      echo old >.base
      When run reconcile startPath
      The status should equal 1
      The output should include 'Reconciling'
      The stderr should include 'creds/cred'
      The contents of file .base should equal old
      Assert test -z "$(find . -name '.base.*')"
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
