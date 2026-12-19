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
    tool pgrep </dev/null
    format=json
    target=app.json
    desired=/desired.json
    unprunedDesired=
    createIfMissing=1
    removing=
    unit=
    basePath=
    seed=
    credentialId=
    quitTimeout=10
    asUser=
    pgrepNameLimit=
    dryRun=
    configGraftArgs=()
    whileRunningSkip=()
    whileRunningRestart=()
    decodeEncodeFlags=()
  }
  BeforeEach 'setup'

  # Whether the stub's log holds exactly `$1` as a line.
  called_exactly() { grep -qxF -- "$1" "$CALLS"; }

  # Runs a probe's own `bin/reconcile` with `$@` (BASE, then `--dry-run`, which
  # only home-manager's probes read), its `preSetup` sourcing the attributes the
  # example set.
  reconcile() {
    probe=$1
    shift
    declare -p format target desired unprunedDesired createIfMissing removing unit basePath \
      seed credentialId quitTimeout asUser pgrepNameLimit configGraftArgs \
      whileRunningSkip whileRunningRestart decodeEncodeFlags >"$work/attrs.sh"
    # Only when set, so it never clears the one a `--dry-run` argument set.
    [[ -z $dryRun ]] || declare -p dryRun >>"$work/attrs.sh"
    RECONCILER_ATTRS=$work/attrs.sh "$root/$probe" "$@"
  }

  Describe 'the driver'
    It "prints each command on home-manager's dry run instead of running it"
      configGraftArgs=(--merge-key=name)
      When run reconcile file /base.json --dry-run
      The status should be success
      The line 1 of output should equal 'config-graft: Reconciling managed json file app.json'
      The line 2 of output should equal "config-graft json app.json /desired.json /base.json --merge-key=name"
      The lines of output should equal 2
      Assert not_called 'config-graft '
    End

    It 'refuses a hook that sets an attribute no phase may change'
      export RECONCILER_PRE_GUARD='target=elsewhere.json'
      When run reconcile file /base.json
      The status should be failure
      The stderr should include 'target: readonly variable'
      Assert not_called 'config-graft '
    End

    It 'lets a hook set BASE'
      export RECONCILER_PRE_GUARD='base=/other-base.json'
      When run reconcile file /base.json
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

    It 'takes DESIRED and the seed from credentials, and creates files private'
      credentialId=config-graft-json-x
      basePath=$work/.app.json.base
      export CREDENTIALS_DIRECTORY=$work/creds
      mkdir creds
      echo desired >creds/config-graft-json-x
      echo seed >creds/config-graft-json-x-seed
      When run reconcile startPath
      The status should be success
      The output should include 'Reconciling app.json'
      Assert called_exactly "config-graft json app.json $work/creds/config-graft-json-x $work/creds/config-graft-json-x-seed"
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
      echo seed >creds/config-graft-json-x-seed
      When run reconcile startPath
      The status should be success
      The line 1 of output should equal 'config-graft: running setup'
      The line 2 of output should equal 'config-graft: running checkTarget'
      The output should include 'config-graft: running graftUnpruned'
      The output should not include 'config-graft: running guard'
    End

    It 'removes the quit list once it exits'
      whileRunningRestart=(com.example.App)
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      Assert test ! -e "$(grep -o -- '--quit-list [^ ]*' "$CALLS" | head -n 1 | cut -d' ' -f2)"
    End
  End

  Describe 'guardPhase, and on Darwin releasePhase'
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
      dryRun=1
      When run reconcile darwinFile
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

  # Every probe holds its own copy of the guard, which kcov counts file by file;
  # the Darwin one also has the quit half and the release.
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

  # Every probe holds its own copy of the driver's phase header, which kcov
  # counts file by file.
  Describe "the phase header under CONFIG_GRAFT_DEBUG"
    Parameters
      file setup
      domain setup
      directory setup
      unitFile dryActivate
      darwinFile setup
    End

    It "names each of the $1 entry's phases before it runs"
      export CONFIG_GRAFT_DEBUG=1
      When run reconcile "$1"
      The status should be success
      The line 1 of output should equal "config-graft: running $2"
      The output should include 'config-graft: running setup'
      The output should include 'config-graft: running guard'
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
      'missing' ''
      'empty' empty
    End

    It "leaves a target alone without createIfMissing when $1"
      [ "$2" = empty ] && : >app.json
      createIfMissing=
      When run reconcile file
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
      unit=app
      export STUB_STATE=$1
      When run reconcile unitFile
      The status should be success
      The output should equal 'config-graft: Leaving app.json alone: app is running and its settings did not change'
      Assert called 'systemctl is-active app.service'
      Assert not_called 'config-graft '
    End
  End

  Describe 'a stopped unit'
    Parameters
      'inactive' inactive 3
      'failed' failed 3
      "the initrd's silent chroot" '' 0
    End

    It "merges when systemctl reports $1"
      unit=app
      export STUB_STATE=$2 STUB_STATUS=$3
      When run reconcile unitFile
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert called 'config-graft json app.json'
    End
  End

  Describe "a unit entry's basePhase"
    It "uses the generation's BASE without a basePath"
      When run reconcile unitFile /base.json
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft json app.json /desired.json /base.json'
    End

    It "takes a leftover basePath as BASE over the generation's"
      echo last >.base
      basePath=.base
      seed=/seed
      When run reconcile unitFile /base.json
      The status should be success
      The output should include 'Removed .base, the BASE left from its start path'
      Assert called 'config-graft json app.json /desired.json .base'
      Assert test ! -e .base
    End

    It 'never follows a symlinked basePath'
      echo last >elsewhere
      ln -s elsewhere .base
      basePath=.base
      seed=/seed
      When run reconcile unitFile /base.json
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft json app.json /desired.json /base.json'
      Assert test -L .base
    End

    It "takes an unused seed with no basePath and no BASE in the generation"
      echo seed >seed
      basePath=.base
      seed=$work/seed
      When run reconcile unitFile
      The status should be success
      The output should include 'Reconciling'
      Assert called "config-graft json app.json /desired.json $work/seed"
    End

    It "prefers the generation's BASE to a seed"
      echo seed >seed
      basePath=.base
      seed=$work/seed
      When run reconcile unitFile /base.json
      The status should be success
      The output should include 'Reconciling'
      Assert called 'config-graft json app.json /desired.json /base.json'
    End

    It 'grafts with no BASE when neither exists'
      basePath=.base
      seed=$work/missing-seed
      When run reconcile unitFile
      The status should be success
      The output should include 'Reconciling'
      Assert called_exactly 'config-graft json app.json /desired.json '
    End
  End

  Describe "a unit entry's grafts and cleanupPhase"
    It 'grafts the unpruned keys second, with no BASE, both through the programs'
      unprunedDesired=/unpruned.json
      configGraftArgs=(--merge-key=name)
      decodeEncodeFlags=(--decode /bin/decode --encode /bin/encode)
      When run reconcile unitFile /base.json
      The status should be success
      The output should include 'Reconciling'
      Assert called_exactly 'config-graft json app.json /desired.json /base.json --merge-key=name --decode /bin/decode --encode /bin/encode'
      Assert called_exactly 'config-graft json app.json /unpruned.json --no-prune --merge-key=name --decode /bin/decode --encode /bin/encode'
      The contents of file app.json should equal "$(printf '/desired.json\n/unpruned.json')"
    End

    It 'never grafts the unpruned keys, or deletes the leftover, after a failed main graft'
      echo last >.base
      basePath=.base
      unprunedDesired=/unpruned.json
      export STUB_FAILS=/desired.json
      When run reconcile unitFile
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert not_called '/unpruned.json'
      Assert test -e .base
    End

    It 'keeps the leftover when the unpruned graft fails'
      echo last >.base
      basePath=.base
      unprunedDesired=/unpruned.json
      export STUB_FAILS=/unpruned.json
      When run reconcile unitFile
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
      Assert test -e .base
    End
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

  It "prints a unit entry's grafts and the leftover's deletion when dryRun is set, and keeps it"
    echo last >.base
    basePath=.base
    unprunedDesired=/unpruned.json
    dryRun=1
    When run reconcile unitFile
    The status should be success
    The line 2 of output should equal 'config-graft json app.json /desired.json .base'
    The line 3 of output should equal 'config-graft json app.json /unpruned.json --no-prune'
    The line 4 of output should equal 'rm -f -- .base'
    The lines of output should equal 4
    Assert not_called 'config-graft '
    Assert test -e .base
  End

  It "says what a unit entry would do on NixOS's dry-activate, and keeps the leftover"
    echo last >.base
    basePath=.base
    unprunedDesired=/unpruned.json
    When run reconcile unitFile "" --dry-run
    The status should be success
    The line 1 of output should equal 'config-graft: Reconciling managed json file app.json'
    The line 2 of output should equal 'config-graft: would run config-graft json app.json /desired.json .base'
    The line 3 of output should equal 'config-graft: would run config-graft json app.json /unpruned.json --no-prune'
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
        'config-graft: Reconciling app.json' \
        'config-graft: Leaving app.json alone: it does not exist yet or is empty')"
      Assert not_called config-graft-while-running
      Assert test ! -e .base
    End

    It 'merges against basePath and replaces it with DESIRED'
      echo old >.base
      echo desired >creds/cred
      echo seed >creds/cred-seed
      When run reconcile startPath
      The status should be success
      The output should equal 'config-graft: Reconciling app.json'
      Assert called "config-graft json app.json $work/creds/cred $work/.base"
      The contents of file .base should equal desired
    End

    It 'takes the seed when there is no basePath yet'
      echo seed >creds/cred-seed
      echo desired >creds/cred
      When run reconcile startPath
      The status should be success
      The output should include 'app.json has no BASE yet; using what activation applied last'
      Assert called "config-graft json app.json $work/creds/cred $work/creds/cred-seed"
      The contents of file .base should equal desired
    End
  End

  Describe "a start-path entry's dry run"
    BeforeEach 'credentials'

    It 'prints the merge when dryRun is set'
      echo desired >creds/cred
      dryRun=1
      When run reconcile startPath
      The status should be success
      The line 2 of output should equal "config-graft json app.json $work/creds/cred "
      Assert not_called 'config-graft '
    End
  End

  Describe "a start-path entry's unusable seed"
    BeforeEach 'credentials'

    Parameters
      "reads none" none
      "is empty" ''
    End

    It "takes no BASE when the seed $1"
      printf '%s' "$2" >creds/cred-seed
      echo desired >creds/cred
      When run reconcile startPath
      The status should be success
      The output should equal 'config-graft: Reconciling app.json'
      Assert called_exactly "config-graft json app.json $work/creds/cred "
    End
  End

  Describe "a start-path entry's keep-base cleanupPhase"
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
      configGraftArgs=(--merge-key=name)
      When run reconcile domain /base.plist
      The status should be success
      The output should equal 'config-graft: Reconciling managed plist domain com.example.app'
      Assert called "defaults export com.example.app "
      Assert called '/desired.plist /base.plist --plist-format binary --merge-key=name'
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
      configGraftArgs=(--manage-root --xattrs safe)
      When run reconcile directory /base-tree
      The status should be success
      The output should equal 'config-graft: Reconciling managed directory tree tree'
      Assert called 'config-graft directory --manage-root --xattrs safe tree /desired-tree /base-tree'
    End

    It 'removes what was applied from a directory when removing'
      mkdir tree
      removing=1
      When run reconcile directory /base-tree
      The status should be success
      The output should equal 'config-graft: Removing what was last applied to managed directory tree tree'
      Assert called 'config-graft directory tree /desired-tree /base-tree'
    End

    It 'prints the graft on a dry run'
      When run reconcile directory /base-tree --dry-run
      The status should be success
      The line 2 of output should equal "config-graft directory tree /desired-tree /base-tree"
      Assert not_called 'config-graft '
    End

    It 'leaves a target that is not a directory alone when removing'
      echo file >tree
      removing=1
      When run reconcile directory /base-tree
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

    It 'decodes the original into $decoded and prints it, its own output on stderr'
      printf 'wrapped:{"a": 1}' >original
      When run tell decode 0
      The status should be success
      The output should equal '{"a": 1}'
      The stderr should equal "decode format=json target=$work/app.json resolved=/real/app.json first=0 desired="
    End

    It 'prints nothing when the phases write no $decoded'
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

    It 'encodes stdin from $decoded into $result in a private directory it removes'
      Data '{"a": 1}'
      When run tell encode 0
      The status should be success
      The output should equal 'wrapped:{"a": 1}'
      The stderr should start with 'encode in '
      Assert test ! -e "$(printf '%s' "$(tell encode 0 2>&1 >/dev/null <<<x)" | cut -d' ' -f3)"
    End

    It 'fails when a phase fails'
      Data 'fail'
      When run tell encode 0
      The status should equal 3
      The stderr should start with 'encode in '
    End
  End
End
