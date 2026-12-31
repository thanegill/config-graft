Describe 'reconciler phases'
  # From the dev shell, at the repository root:
  #   d=$PWD/reconciler/tests/phases
  #   c=".#checks.$(nix config show system).reconciler-phases"
  #   RECONCILER_PROBES=$(nix build --no-link --print-out-paths "$c.probes") \
  #   RECONCILER_PROGRAMS=$(nix build --no-link --print-out-paths "$c.programs") \
  #     shellspec --shell bash "$d/phases_spec.sh"
  root="${RECONCILER_PROBES:?set by checks.<system>.reconciler-phases}"
  programs="${RECONCILER_PROGRAMS:?set by checks.<system>.reconciler-phases}"

  # The PATH before any example's stubs.
  export SPEC_BASE_PATH="$PATH"

  # Writes a stub for the tool named `$1` into the example's own `bin`, which
  # only that example's PATH holds, since a phase calls each tool by its real
  # name. Its body is read from stdin as bash; every stub logs "<name> <argv>"
  # to $CALLS. The nix sandbox has no /usr/bin/env for its shebang.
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
  # or good), and fails `import` when $STUB_IMPORT is `fail`.
  # Each app's running state is a file the stubs share, `app.<id>`, none for one that
  # is not: osascript answers `is running` from it (or fails, `queryfails`, or fails
  # as an app that is not installed does, `notinstalled`, -1728) and, told to quit,
  # clears it (`ok`), leaves it set (`stuck`), clears it but reports the reply timing
  # out (`slow`, -1712) or the connection dropping (`dies`, -609), keeps answering
  # `true` from the first check after the quit and while the poll sleeps between
  # checks, then exits at the first check not preceded by a sleep (`late`: after the
  # poll gives up, by either bound), refuses with the Automation error (`denied`,
  # -1743, or `consent`, -1744), replies only after two seconds and stays up
  # (`slowstuck`), exits and then fails every check after the poll's (`vanishes`), or
  # clears it as the run is interrupted (`interrupts`), by $STUB_QUIT_FIRST for
  # com.example.First and $STUB_QUIT_SECOND for any other. It says loginwindow runs
  # unless $STUB_NO_SESSION, as a session that sees no app would, and
  # $STUB_ODD_ANSWER in place of any app's answer. `open` sets the state again, or
  # fails with $STUB_OPEN_FAILS, and `sleep` only marks that a sleep happened.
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
    export STUB_CHECK=3 STUB_DIR=$work STUB_QUIT_FIRST=ok STUB_QUIT_SECOND=ok
    unset STUB_FAILS STUB_WARNING RECONCILER_PRE_GUARD RECONCILER_POST_GRAFT
    unset RECONCILER_PRE_RECORD RECONCILER_RELOAD RECONCILER_RELEASE RECONCILER_POST_RELEASE
    unset STUB_OPEN_FAILS STUB_NO_SESSION STUB_ODD_ANSWER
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
    # As nix-store makes a garbage collector root, whose link it prints.
    tool nix-store <<<'mkdir -p "$(dirname "$4")"; ln -sfn "$2" "$4"; echo "$4"'
    export NIX_STATE_DIR=$work/state
    tool osascript <<'STUB'
script="$*"
id=${script#*application id \"}
id=${id%%\"*}
app=$STUB_DIR/app.$id
case "$id" in
  com.example.First) mode=$STUB_QUIT_FIRST ;;
  com.apple.loginwindow)
    [ -n "${STUB_NO_SESSION:-}" ] && echo false || echo true
    exit
    ;;
  *) mode=$STUB_QUIT_SECOND ;;
esac
case "$script" in
  *"is running"*)
    if [ -n "${STUB_ODD_ANSWER:-}" ]; then
      echo "$STUB_ODD_ANSWER"
      exit
    fi
    if [ "$mode" = queryfails ]; then
      echo "execution error: Connection is invalid. (-609)" >&2
      exit 1
    fi
    if [ "$mode" = notinstalled ]; then
      # As Darwin prints it, curly apostrophe (U+2019) and all.
      printf 'syntax error: Can\342\200\231t get application id "%s". (-1728)\n' "$id" >&2
      exit 1
    fi
    echo "warning: noise on stderr" >&2
    if [ "$mode" = vanishes ] && [ -f "$STUB_DIR/quit.$id" ]; then
      if [ -f "$STUB_DIR/polled.$id" ]; then exit 1; fi
      touch "$STUB_DIR/polled.$id"
    fi
    if [ -f "$STUB_DIR/late.$id" ]; then
      if [ "$(cat "$STUB_DIR/late.$id")" = quit ]; then
        echo polling >"$STUB_DIR/late.$id"
      elif ! rm "$STUB_DIR/slept" 2>/dev/null; then
        echo false >"$app"
      fi
    fi
    cat "$app" 2>/dev/null || echo false
    ;;
  *"to quit"*)
    case "$mode" in
      ok) echo false >"$app" ;;
      stuck) ;;
      slow)
        echo false >"$app"
        echo "execution error: AppleEvent timed out. (-1712)" >&2
        exit 1
        ;;
      dies)
        echo false >"$app"
        echo "execution error: Connection is invalid. (-609)" >&2
        exit 1
        ;;
      late) echo quit >"$STUB_DIR/late.$id" ;;
      denied)
        echo "execution error: Not authorized to send Apple events to $id. (-1743)" >&2
        exit 1
        ;;
      consent)
        echo "execution error: Not authorized to send Apple events to $id. (-1744)" >&2
        exit 1
        ;;
      slowstuck) PATH=$SPEC_BASE_PATH sleep 2 ;;
      vanishes)
        echo false >"$app"
        touch "$STUB_DIR/quit.$id"
        ;;
      interrupts)
        echo false >"$app"
        kill -TERM "$RUN_PID"
        ;;
    esac
    ;;
esac
STUB
    tool open <<'STUB'
if [ -n "${STUB_OPEN_FAILS:-}" ]; then exit 1; fi
echo true >"$STUB_DIR/app.${*: -1}"
STUB
    tool sleep <<'STUB'
touch "$STUB_DIR/slept"
STUB
    tool launchctl <<'STUB'
shift 2
exec "$@"
STUB
    tool sudo <<'STUB'
shift 2
exec "$@"
STUB
    tool id <<<'echo 501'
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
    procDirectory=$work/proc
    processes bash
    quitTimeout=10
    asUser=
    configGraftArgs=()
    skipIfRunning=()
    restartIfChanged=()
    decodeEncodeFlags=()
    ownAttributes=()
  }
  BeforeEach 'setup'

  # Makes `procDirectory` one that holds a process of each name, as Linux's /proc.
  processes() {
    rm -rf "$procDirectory"
    mkdir "$procDirectory"
    pid=0
    for name in "$@"; do
      pid=$((pid + 1))
      mkdir "$procDirectory/$pid"
      printf '%s\n' "$name" >"$procDirectory/$pid/comm"
    done
  }

  # Makes a DESIRED that exists, which a unit entry copies.
  real_desired() {
    echo desired >desired.json
    desired=$work/desired.json
  }

  # Whether a line of the stubs' log holds `$1`.
  called() { grep -qF -- "$1" "$CALLS"; }

  # A missing or unreadable log is no answer, so only grep's "no match" counts.
  not_called() {
    grep_status=0
    called "$1" || grep_status=$?
    [ "$grep_status" -eq 1 ]
  }

  # Whether the stubs' log holds exactly `$1` as a line.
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

  # Whether `link` points at `$1`.
  recorded() { [ "$(readlink link)" = "$1" ]; }

  # Runs a probe's own `bin/reconcile` with `$@` (the BASE link, then `--dry-run`),
  # its prologue sourcing the attributes the example set.
  reconcile() {
    probe=$1
    shift
    declare -p format target desired createIfMissing removing unit base basePath \
      baseRecord privateCopy hostRoot procDirectory quitTimeout asUser configGraftArgs \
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
      The line 3 of output should equal 'registerBase link /record'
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

    It 'removes its temporary files once it exits'
      skipIfRunning=(com.example.App)
      restartIfChanged=(com.example.App)
      export TMPDIR=$work/tmp
      mkdir tmp
      When run reconcile domain
      The status should be success
      The output should include 'Reconciling'
      Assert called 'osascript '
      Assert test -z "$(ls tmp)"
    End

    It 'asks about no app, and quits and relaunches none, for an entry that names none'
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      Assert not_called osascript
      Assert not_called 'open '
    End

    It 'fails a run that succeeded when releasePhase or a hook of it fails'
      restartIfChanged=(com.example.App)
      export RECONCILER_POST_RELEASE='(exit 5); echo went on >released'
      When run reconcile darwinFile
      The status should equal 5
      The output should include 'Reconciling'
      The contents of file released should equal 'went on'
    End

    It "keeps a failed graft's status when releasePhase fails too"
      export STUB_FAILS=/desired.json RECONCILER_POST_RELEASE='(exit 5)'
      When run reconcile darwinFile
      The status should equal 3
      The output should include 'Reconciling'
      The stderr should equal 'stub: refused app.json'
    End

    It 'names releasePhase under CONFIG_GRAFT_DEBUG, after a failed graft too'
      export CONFIG_GRAFT_DEBUG=1 STUB_FAILS=/desired.json
      When run reconcile darwinFile
      The status should equal 3
      The line 1 of output should equal 'config-graft: running guard'
      The output should include 'config-graft: running graft'
      The output should end with 'config-graft: running release'
      The stderr should equal 'stub: refused app.json'
    End
  End

  # Whether the run grafted.
  grafted() { grep -q '^config-graft ' "$CALLS"; }
  not_grafted() { ! grafted; }

  # Every probe holds its own copy of its guard, which kcov counts file by file.
  Describe 'guardPhase'
    Parameters
      file
      domain
      directory
      linuxFile
      unit
      darwinFile
    End

    BeforeEach 'real_desired'

    It "goes on to the $1 entry's merge while nothing listed runs"
      skipIfRunning=(MeetingBar)
      When run reconcile "$1"
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal ''
      Assert grafted
    End

    It "skips the $1 entry, with success, while a listed one runs"
      skipIfRunning=(MeetingBar)
      echo true >app.MeetingBar
      processes bash MeetingBar
      When run reconcile "$1"
      The status should be success
      The stderr should equal 'config-graft: warning: Skipping app.json: MeetingBar is running (skipIfRunning)'
      Assert not_grafted
    End

    It "skips the $1 entry, with success, when there is no telling"
      skipIfRunning=(MeetingBar)
      processes
      export STUB_QUIT_SECOND=queryfails
      When run reconcile "$1"
      The status should be success
      The stderr should include 'config-graft: warning: Skipping app.json: could not tell wh'
      Assert not_grafted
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

    Describe 'on Linux'
      linux_attributes() {
        attributes app processNames exitStatus hookStatus
        skipIfRunning=(MeetingBar)
        export RECONCILER_RELEASE=$shows
      }
      BeforeEach 'real_desired' 'linux_attributes'

      It 'keeps its value, and may be read-only'
        export RECONCILER_PRE_GUARD="readonly ${ownAttributes[*]}" RECONCILER_POST_GRAFT=$shows
        When run reconcile linuxFile
        The status should be success
        The line 2 of output should equal "$own"
        The line 3 of output should equal "$own"
      End

      It 'keeps its value for releasePhase when the entry is skipped'
        processes bash MeetingBar
        When run reconcile linuxFile
        The status should be success
        The output should equal "$own"
        The stderr should include 'MeetingBar is running'
      End
    End

    Describe 'on Darwin'
      darwin_attributes() {
        attributes app running blocked errors error request reply deadline tries seconds
        skipIfRunning=(MeetingBar)
        restartIfChanged=(com.example.First)
        echo true >app.com.example.First
        export RECONCILER_POST_RELEASE=$shows TMPDIR=$work/tmp
        mkdir tmp
      }
      BeforeEach 'darwin_attributes'

      It 'keeps its value, and may be read-only, while apps are quit and relaunched'
        export RECONCILER_PRE_GUARD="readonly ${ownAttributes[*]}" RECONCILER_POST_GRAFT=$shows
        When run reconcile darwinFile
        The status should be success
        The line 2 of output should equal "$own"
        The line 3 of output should equal "$own"
        Assert called 'open -g -b com.example.First'
      End

      It 'keeps its value for releasePhase when the entry is skipped'
        echo true >app.MeetingBar
        When run reconcile darwinFile
        The status should be success
        The output should equal "$own"
        The stderr should include 'MeetingBar is running'
      End

      It 'keeps its value for releasePhase, which leaves no temporary file, when the merge cannot succeed'
        export STUB_CHECK=1
        When run reconcile darwinFile
        The status should equal 1
        The line 2 of output should equal "$own"
        The stderr should include 'config-graft cannot merge it'
        Assert test -z "$(ls tmp)"
      End

      It 'keeps its value for releasePhase, which leaves no temporary file, when a quit is interrupted'
        export STUB_QUIT_FIRST=interrupts
        export RECONCILER_PRE_GUARD='export RUN_PID=$$'
        When run reconcile darwinFile
        The status should equal 143
        The line 2 of output should equal "$own"
        The stderr should include 'Terminated'
        Assert test -z "$(ls tmp)"
      End
    End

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

  Describe "Linux's guardPhase"
    BeforeEach 'real_desired'

    It 'skips the entry when a later name runs'
      skipIfRunning=(MeetingBar 'Other App')
      processes bash 'Other App' systemd
      When run reconcile linuxFile
      The status should be success
      The stderr should equal 'config-graft: warning: Skipping app.json: Other App is running (skipIfRunning)'
      Assert not_grafted
    End

    # Each name listed, and the one the kernel gives its process: 15 bytes of it, cut
    # through the middle of a character too. An activation runs in the user's locale.
    Describe 'finds a process'
      Parameters
        MeetingBar MeetingBar
        Long.Process-Name.App Long.Process-Na
        $'abcdefghijklmn\303\274x' $'abcdefghijklmn\303'
        $'\303\234n\303\257c\303\266d\303\251-Prozess-Name' $'\303\234n\303\257c\303\266d\303\251-Pro'
        'a\b[c{d(e)f^g$h' 'a\b[c{d(e)f^g$h'
        'i?j*k+l|m.n]o}' 'i?j*k+l|m.n]o}'
      End

      It "by the 15 bytes the kernel keeps of $1"
        export LC_ALL=C.UTF-8
        skipIfRunning=("$1")
        processes bash "$2" systemd
        When run reconcile linuxFile
        The status should be success
        The stderr should equal "config-graft: warning: Skipping app.json: $1 is running (skipIfRunning)"
        Assert not_grafted
      End
    End

    Describe 'takes a name for itself alone'
      Parameters
        Meeting MeetingBar
        Bar MeetingBar
        meetingbar MeetingBar
        MeetingBar Meeting
        'Meeting*' MeetingBar
        'Meeting.ar' MeetingBar
        '[M]eetingBar' MeetingBar
        'Meeting|Bar' Bar
      End

      It "not $1 for $2"
        skipIfRunning=("$1")
        processes bash "$2" systemd
        When run reconcile linuxFile
        The status should be success
        The output should include 'Reconciling'
        The stderr should equal ''
        Assert grafted
      End
    End

    It 'still finds a name when another process ends while it reads'
      skipIfRunning=(MeetingBar)
      processes bash bash MeetingBar
      rm "$procDirectory/2/comm"
      ln -s gone "$procDirectory/2/comm"
      When run reconcile linuxFile
      The status should be success
      The stderr should equal 'config-graft: warning: Skipping app.json: MeetingBar is running (skipIfRunning)'
      Assert not_grafted
    End

    It 'skips the entry when the directory is missing'
      skipIfRunning=(MeetingBar)
      procDirectory=$work/nowhere
      When run reconcile linuxFile
      The status should be success
      The stderr should equal 'config-graft: warning: Skipping app.json: could not tell what is running (skipIfRunning)'
      Assert not_grafted
    End

    It 'reads nothing for an entry that lists nothing'
      procDirectory=$work/nowhere
      When run reconcile linuxFile
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal ''
      Assert grafted
    End
  End

  Describe "Darwin's guardPhase"
    # The first and second app's running state, or `unknown` for an id macOS does
    # not know and `fails` for a question that fails.
    states() {
      local app state
      skipIfRunning=(com.example.First com.example.Second)
      for app in First Second; do
        state=$1
        shift
        case $state in
          unknown) declare -gx "STUB_QUIT_${app^^}=notinstalled" ;;
          fails) declare -gx "STUB_QUIT_${app^^}=queryfails" ;;
          *) echo "$state" >"app.com.example.$app" ;;
        esac
      done
    }
    unknown="config-graft: warning: app.json: macOS knows no app com.example.First, so it counts as not running: it is misspelt, not installed, or a launchd service's label (skipIfRunning)"

    It 'lets the entry go ahead while neither app runs'
      states false false
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal ''
      Assert called 'osascript -e application id "com.example.Second" is running'
      Assert not_called launchctl
      Assert test "$(grep -c com.apple.loginwindow "$CALLS")" = 1
      Assert grafted
    End

    It 'skips the entry when the first app runs, without asking about the second'
      states true false
      When run reconcile darwinFile
      The status should be success
      The stderr should equal 'config-graft: warning: Skipping app.json: com.example.First is running (skipIfRunning)'
      Assert not_called 'osascript -e application id "com.example.Second" is running'
      Assert not_grafted
    End

    It 'skips the entry when a later app runs'
      states false true
      When run reconcile darwinFile
      The status should be success
      The stderr should equal 'config-graft: warning: Skipping app.json: com.example.Second is running (skipIfRunning)'
      Assert not_grafted
    End

    It 'warns once about an id macOS does not know, and lets the entry go ahead'
      states unknown false
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal "$unknown"
      Assert grafted
    End

    It 'still skips for an app that runs after an unknown id'
      states unknown true
      When run reconcile darwinFile
      The status should be success
      The line 1 of stderr should equal "$unknown"
      The line 2 of stderr should equal 'config-graft: warning: Skipping app.json: com.example.Second is running (skipIfRunning)'
      Assert not_grafted
    End

    It 'skips the entry, showing the error, when the question fails'
      states fails false
      When run reconcile darwinFile
      The status should be success
      The line 1 of stderr should equal 'execution error: Connection is invalid. (-609)'
      The line 2 of stderr should equal 'config-graft: warning: Skipping app.json: could not tell whether com.example.First is running (skipIfRunning)'
      Assert not_grafted
    End

    It 'skips the entry on an answer that is neither true nor false'
      states false false
      export STUB_ODD_ANSWER=maybe
      When run reconcile darwinFile
      The status should be success
      The stderr should include 'could not tell whether com.example.First is running (skipIfRunning)'
      Assert not_grafted
    End

    Describe 'from a session that sees no app'
      Parameters
        false
        unknown
      End

      It "skips the entry rather than take $1 for an answer"
        states "$1" false
        export STUB_NO_SESSION=1
        When run reconcile darwinFile
        The status should be success
        The line 1 of stderr should equal 'config-graft: warning: No app can be seen from here; run the activation from a session at the screen, not over ssh'
        The line 2 of stderr should equal 'config-graft: warning: Skipping app.json: could not tell whether com.example.First is running (skipIfRunning)'
        Assert not_grafted
      End
    End

    Describe 'as asUser'
      Parameters
        false grafted
        true not_grafted
        unknown grafted
        fails not_grafted
      End

      It "asks through launchctl asuser and sudo, and takes $1 as it would its own"
        states "$1" false
        asUser=alice
        When run reconcile darwinFile
        The status should be success
        if [ "$2" = grafted ]; then
          The output should include 'Reconciling'
        fi
        if [ "$1" != false ]; then
          The stderr should include 'com.example.First'
        fi
        Assert "$2"
        Assert called 'launchctl asuser 501 sudo --user=alice -- osascript -e application id "com.example.First" is running'
      End
    End

    Describe 'a bundle id'
      Parameters:value TeXShop 'org.mozilla.pale moon' com.softube.Console1OSD_Release

      It "may be $1"
        echo true >"app.$1"
        skipIfRunning=("$1")
        When run reconcile darwinFile
        The status should be success
        The stderr should equal "config-graft: warning: Skipping app.json: $1 is running (skipIfRunning)"
      End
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
      echo true >app.com.example.App
      export RECONCILER_PRE_RECORD='echo record >>"$CALLS"'
    }

    # What the stubs were asked to change, in order.
    steps() {
      sed -n -e 's/^osascript .* to quit .*/quit/p' -e 's/^open .*/relaunch/p' \
        -e 's/^\(config-graft [a-z]*\).*/\1/p' -e '/^record$/p' \
        -e 's/^\(defaults import\).*/\1/p' "$CALLS" | paste -sd , -
    }

    It "quits no app and grafts nothing when the merge would change nothing in the $1 entry, and records it"
      restarting "$2" "$3"
      export STUB_CHECK=0 STUB_WARNING='stub: a warning'
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal 'stub: a warning'
      Assert test "$(steps)" = record
      Assert recorded /record
      Assert test "$(wc -l <"$CHECKS")" -eq 1
    End

    It "asks once about the $1 entry, before it quits an app, and again only for its reload"
      restarting "$2" "$3"
      export STUB_WARNING='stub: a warning'
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert test "$(steps | sed 's/defaults import,//')" = "quit,config-graft $2,record,relaunch"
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

    It "asks once whether the $1 entry can see any app, for both options"
      restarting "$2" "$3"
      skipIfRunning=(com.example.First)
      echo false >app.com.example.First
      echo false >app.com.example.App
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert called 'application id "com.example.App" is running'
      Assert test "$(grep -c com.apple.loginwindow "$CALLS")" = 1
    End

    It "relaunches the $1 entry's app after a failed graft, and fails with the graft"
      restarting "$2" "$3"
      export STUB_FAILS=/desired.json
      When run reconcile "$1" link
      The status should equal "$([ "$1" = darwinFile ] && echo 3 || echo 1)"
      The output should include 'Reconciling'
      The line 1 of stderr should include 'stub: refused'
      Assert test "$(steps)" = "quit,config-graft $2,relaunch"
    End
  End

  # quitApp and releasePhase, in each probe that has them: First and Second are the
  # apps to quit, and the run then grafts, when it is let.
  Describe 'restartIfChanged'
    first_and_second() {
      restartIfChanged=(com.example.First com.example.Second)
      quitTimeout=1
    }
    BeforeEach 'first_and_second'

    relaunched() {
      sed -n 's/^open -g -b com\.example\.//p' "$CALLS" | paste -sd , -
    }

    asked() { grep -qF "application id \"com.example.$1\" to quit" "$CALLS"; }
    not_asked() { ! asked "$1"; }

    Describe 'each case'
      # One case per line: the probe, a name, each app's state before the run and how
      # it answers a quit, then whether the run grafted, the apps `open` relaunched,
      # and what the skip warning carries (`-` for none).
      Parameters:dynamic
        for probe in darwinFile domain; do
          %data "$probe" quits true true ok ok grafted First,Second -
          %data "$probe" notRunning false false ok ok grafted '' -
          %data "$probe" oneRunning false true ok ok grafted Second -
          %data "$probe" timesOut true true ok stuck not_grafted First 'com.example.Second did not quit within 1 second'
          %data "$probe" firstStuck true true stuck ok not_grafted '' 'com.example.First did not quit within 1 second'
          %data "$probe" slowReply true false slow ok grafted First -
          %data "$probe" dies true false dies ok not_grafted First 'asking com.example.First to quit failed: execution error: Connection is invalid. (-609)'
          %data "$probe" lateExit true false late ok not_grafted First 'com.example.First did not quit within 1 second'
          %data "$probe" denied true true ok denied not_grafted First 'not allowed to ask com.example.Second to quit; allow it under Privacy & Security > Automation'
          %data "$probe" queryFails true true queryfails ok not_grafted '' 'could not tell whether com.example.First is running'
          %data "$probe" notInstalled true true notinstalled ok grafted Second -
          %data "$probe" consent true true ok consent not_grafted First 'not allowed to ask com.example.Second to quit; allow it under Privacy & Security > Automation'
          %data "$probe" vanishes true false vanishes ok grafted First -
        done
      End

      It "handles $2 for the $1 entry"
        echo "$3" >app.com.example.First
        echo "$4" >app.com.example.Second
        export STUB_QUIT_FIRST=$5 STUB_QUIT_SECOND=$6
        When run reconcile "$1"
        The status should be success
        The output should include 'Reconciling'
        Assert "$7"
        Assert test "$(relaunched)" = "$8"
        if [ "$9" = - ]; then
          The stderr should not include 'warning: Skipping'
        else
          The stderr should include "config-graft: warning: Skipping app.json: $9 (restartIfChanged)"
        fi
        if [ "$2" = notRunning ] || [ "$2" = notInstalled ]; then
          Assert not_asked First
        fi
        if [ "$2" = firstStuck ] || [ "$2" = queryFails ]; then
          Assert not_asked Second
        fi
        if [ "$2" = queryFails ]; then
          The stderr should include '(-609)'
        fi
        if [ "$2" = notInstalled ]; then
          The stderr should equal "config-graft: warning: app.json: macOS knows no app com.example.First, so it counts as not running: it is misspelt, not installed, or a launchd service's label (restartIfChanged)"
        fi
      End
    End

    Describe 'of each probe that has it'
      Parameters
        darwinFile
        domain
      End

      It "skips the $1 entry from a session that sees no app"
        export STUB_NO_SESSION=1
        When run reconcile "$1"
        The status should be success
        The output should include 'Reconciling'
        The stderr should include 'could not tell whether com.example.First is running (restartIfChanged)'
        Assert not_grafted
      End

      It "asks nothing to quit on a dry run of the $1 entry, only saying what it would quit"
        echo true >app.com.example.First
        When run reconcile "$1" '' --dry-run
        The status should be success
        The line 2 of output should equal 'config-graft: Would quit com.example.First and relaunch it after the reconcile'
        The output should not include com.example.Second
        Assert not_called 'to quit'
        Assert not_called 'open '
      End

      It "quits and relaunches the $1 entry's apps as asUser, through launchctl asuser and sudo"
        echo true >app.com.example.First
        asUser=alice
        When run reconcile "$1"
        The status should be success
        The output should include 'Reconciling'
        Assert called 'launchctl asuser 501 sudo --user=alice -- osascript -e with timeout of 1 seconds -e tell application id "com.example.First" to quit'
        Assert called 'launchctl asuser 501 sudo --user=alice -- open -g -b com.example.First'
        Assert called 'id -u -- alice'
      End
    End

    It 'warns about an id macOS does not know on a dry run too'
      export STUB_QUIT_FIRST=notinstalled
      When run reconcile darwinFile '' --dry-run
      The status should be success
      The output should include 'Reconciling'
      The stderr should include 'macOS knows no app com.example.First'
    End

    It 'warns when a relaunch fails, and still succeeds'
      echo true >app.com.example.First
      export STUB_OPEN_FAILS=1
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      The stderr should include 'config-graft: warning: Could not relaunch com.example.First after app.json (restartIfChanged)'
    End

    Describe 'a bundle id'
      Parameters:value TeXShop 'org.mozilla.pale moon' com.softube.Console1OSD_Release

      It "is quit and relaunched whole when it is $1"
        echo true >"app.$1"
        restartIfChanged=("$1")
        export RECONCILER_POST_GRAFT='cat "app.${restartIfChanged[0]}" >grafting'
        When run reconcile darwinFile
        The status should be success
        The output should include 'Reconciling'
        The contents of file grafting should equal false
        The contents of file "app.$1" should equal true
        Assert called "open -g -b $1"
      End
    End

    # The app is listed before it is asked, or this would leave it closed.
    It 'relaunches an app when the run is interrupted while it replies'
      echo true >app.com.example.First
      export STUB_QUIT_FIRST=interrupts RECONCILER_PRE_GUARD='export RUN_PID=$$'
      When run reconcile darwinFile
      The status should equal 143
      The output should include 'Reconciling'
      The stderr should include 'Terminated'
      Assert test "$(relaunched)" = First
      Assert not_grafted
    End

    Describe 'an app it may not ask'
      Parameters:value denied consent

      It "is not among those to relaunch when $1, which keeps the ones before it"
        echo true >app.com.example.First
        echo true >app.com.example.Second
        export STUB_QUIT_SECOND=$1 RECONCILER_POST_RELEASE='echo "${quitApps[*]}" >quit-apps'
        When run reconcile darwinFile
        The status should be success
        The output should include 'Reconciling'
        The stderr should include 'not allowed to ask com.example.Second to quit'
        The contents of file quit-apps should equal com.example.First
      End
    End

    It 'relaunches nothing when no app was asked to quit'
      skipIfRunning=(com.example.First)
      echo true >app.com.example.First
      When run reconcile darwinFile
      The status should be success
      The stderr should include 'com.example.First is running (skipIfRunning)'
      Assert not_called 'open '
    End

    # One deadline covers the reply and the poll: a reply that takes longer than
    # the timeout leaves no time to poll.
    It 'gives up at the deadline, however few polls it has made'
      echo true >app.com.example.First
      export STUB_QUIT_FIRST=slowstuck
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      The stderr should include 'com.example.First did not quit within 1 second'
      Assert not_called 'sleep '
    End

    # Half-second polls up to the timeout: two for a one-second one.
    It 'polls an app that will not quit every half second until the timeout'
      echo true >app.com.example.First
      export STUB_QUIT_FIRST=stuck
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      The stderr should include 'com.example.First did not quit within 1 second'
      Assert test "$(grep -c '^sleep 0.5$' "$CALLS")" = 2
    End

    It 'says seconds, plural, for a longer timeout'
      echo true >app.com.example.First
      quitTimeout=2
      export STUB_QUIT_FIRST=stuck
      When run reconcile darwinFile
      The status should be success
      The output should include 'Reconciling'
      The stderr should include 'com.example.First did not quit within 2 seconds'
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
      echo true >app.com.example.App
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
      Assert called 'open -g -b com.example.App'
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
    tool osascript <<'STUB'
case "$*" in
  *loginwindow*) echo true ;;
  *) echo saved >stored; echo false ;;
esac
STUB
    When run reconcile domain
    The status should be success
    The output should include 'Reconciling'
    The line 1 of contents of file stored should equal saved
    The line 2 of contents of file stored should equal /desired.json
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
      file
      domain
      directory
      linuxFile
      darwinFile
    End

    It "take BASE from the $1 entry's link, and record what it applied"
      applied
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert called '/desired.json link/base'
      Assert recorded /record
    End

    It "merge the $1 entry with no BASE before its first record"
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      Assert not_called link/base
      Assert recorded /record
    End

    It "take no BASE from the $1 entry's link when it is another target's"
      applied elsewhere.json
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'config-graft: Starting fresh on app.json: this entry last applied to elsewhere.json'
      Assert not_called link/base
      Assert recorded /record
    End

    It "take no BASE from the $1 entry's link when it names no target"
      applied
      rm holder/target
      When run reconcile "$1" link
      The status should be success
      The output should include 'config-graft: Starting fresh on app.json: this entry last applied to another target'
      Assert not_called link/base
    End

    It "take BASE from the $1 entry's link when its target ends in a newline, and keep it with nothing to record"
      target=$'app.json\n'
      applied
      When run reconcile "$1" link
      The status should be success
      The output should not include 'Starting fresh'
      Assert called link/base
      Assert recorded holder
    End

    It "warn when what the $1 entry's link points at is gone"
      ln -s collected link
      baseRecord=/record
      When run reconcile "$1" link
      The status should be success
      The output should include 'Reconciling'
      The stderr should equal 'config-graft: warning: Pruning nothing from app.json: what was last applied, link/base, is gone from the Nix store'
      Assert not_called link/base
      Assert recorded /record
    End

    It "take no BASE for the $1 entry after a DESIRED outside the store, whose BASE its link does not hold"
      applied_outside
      When run reconcile "$1" link
      The status should be success
      The output should include 'config-graft: Pruning nothing from app.json: what was last applied came from outside the Nix store'
      Assert not_called link/base
    End

    It "record nothing for the $1 entry without a link"
      baseRecord=/record
      When run reconcile "$1"
      The status should be success
      The output should include 'Reconciling'
      Assert not_called nix-store
    End

    It "record nothing for the $1 entry when it is skipped"
      baseRecord=/record
      skipIfRunning=(MeetingBar)
      echo true >app.MeetingBar
      processes MeetingBar
      When run reconcile "$1" link
      The status should be success
      The stderr should include 'MeetingBar is running'
      Assert test ! -L link
    End

    It "record nothing for the $1 entry when its graft fails"
      baseRecord=/record
      export STUB_FAILS=/desired.json
      When run reconcile "$1" link
      The status should be failure
      The output should include 'Reconciling'
      The stderr should include 'stub: refused'
      Assert test ! -L link
    End
  End

  Describe 'the BASE link'
    # The probes that make the link themselves.
    Parameters
      linuxFile
      unit
    End

    entry() {
      real_desired
      mkdir -p record roots/json
      echo desired >record/base
      baseRecord=$work/record
    }

    # A unit's merge runs on Linux alone, where every link is readable.
    link_is_readable() {
      [ "$1" = unit ] || [ "$(stat -c %A roots/json/app.json | cut -c8)" = r ]
    }

    It "is made with its directory by the $1 entry, readable by any user under a private umask"
      entry
      rm -r roots
      umask 077
      When run reconcile "$1" roots/json/app.json
      The status should be success
      The output should include 'Reconciling'
      Assert test "$(readlink roots/json/app.json)" = "$work/record"
      Assert test "$(stat -c %a roots roots/json | tr '\n' ' ')" = '755 755 '
      Assert link_is_readable "$1"
    End

    It "is replaced by the $1 entry, not written inside of, and leaves no other name behind"
      entry
      mkdir old
      ln -s "$work/old" roots/json/app.json
      ln -s "$work/old" roots/json/.app.json.new
      When run reconcile "$1" roots/json/app.json
      The status should be success
      The output should include 'Reconciling'
      Assert test "$(readlink roots/json/app.json)" = "$work/record"
      Assert test "$(ls -A roots/json)" = app.json
      Assert test -z "$(ls -A old)"
    End

    It "is kept by the $1 entry when it cannot be replaced"
      entry
      ln -s old roots/json/app.json
      tool mv <<<'echo "mv: Read-only file system" >&2; exit 6'
      When run reconcile "$1" roots/json/app.json
      The status should equal 6
      The output should include 'Reconciling'
      The stderr should include 'Read-only file system'
      Assert test "$(readlink roots/json/app.json)" = old
    End

    It "is left alone by the $1 entry when it already says what was applied"
      entry
      echo app.json >record/target
      ln -s "$work/record" roots/json/app.json
      tool ln <<<'exit 6'
      When run reconcile "$1" roots/json/app.json
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
    End
  End

  # Under home-manager the link is a garbage collector root only once Nix lists it.
  Describe 'the BASE link under home-manager'
    # Nix's `gcroots/auto`: a symlink of its own name for each registered link.
    registered() {
      rm -rf state
      mkdir -p state/gcroots/auto
      count=0
      for listed; do
        count=$((count + 1))
        ln -s "$listed" "state/gcroots/auto/$count"
      done
    }
    setup_root() {
      link=$work/roots/json/app.json
      baseRecord=$work/holder
      applied
      mkdir -p roots/json
      ln -s "$work/holder" "$link"
      registered /nix/store/x-profile "$work/other" "$link"
    }
    BeforeEach 'setup_root'

    registers_it() { called_exactly "nix-store --realise $baseRecord --add-root $link"; }

    # Each probe holds its own copy of the check.
    Describe 'is left alone when Nix lists it and it already points there'
      Parameters
        file
        domain
        directory
      End

      It "by the $1 entry"
        When run reconcile "$1" "$link"
        The status should be success
        The output should start with 'config-graft: Reconciling managed'
        The lines of output should equal 1
        Assert not_called nix-store
      End
    End

    It 'is registered when Nix lists it and it points elsewhere'
      baseRecord=/record
      When run reconcile file "$link"
      The status should be success
      The output should equal 'config-graft: Reconciling managed json file app.json'
      Assert registers_it
    End

    # What Nix lists beside the link, or in its place, and is not it.
    Describe 'is registered when Nix does not list it:'
      unlisted() {
        case $1 in
          'no such directory') rm -r state ;;
          'nothing listed') registered ;;
          'an unreadable directory') chmod 000 state/gcroots/auto ;;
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
        When run reconcile file "$link"
        The status should be success
        The output should include 'Reconciling'
        Assert registers_it
        if [[ $1 == 'an unreadable directory' ]]; then chmod 755 state/gcroots/auto; fi
      End
    End

    # Names a pattern would match by another's, and what the list holds instead.
    Describe 'takes an odd name as it is:'
      Parameters
        '*.json' 'app.json'
        '[a]pp.json' 'app.json'
        'back\x2dslash.json' 'back-slash.json'
      End

      It "$1"
        link=$work/roots/json/$1
        ln -sfn "$work/holder" "$link"
        registered "$work/roots/json/$2"
        When run reconcile file "$link"
        The status should be success
        The output should include 'Reconciling'
        Assert registers_it
      End

      It "$1, when Nix lists it"
        link=$work/roots/json/$1
        ln -sfn "$work/holder" "$link"
        registered "$link"
        When run reconcile file "$link"
        The status should be success
        The output should include 'Reconciling'
        Assert not_called nix-store
      End
    End

    # The list is read as lines, so such a name is registered every time.
    Describe 'is never taken as listed for a name a line could be mistaken for:'
      Parameters
        'one line of a listed name' app.json $'x\n'"$SHELLSPEC_TMPBASE/work/roots/json/app.json"$'\ny'
        'a listed name with a newline' $'two\nlines' "$SHELLSPEC_TMPBASE/work/roots/json/"$'two\nlines'
        'a newline by another byte' $'two\001lines' "$SHELLSPEC_TMPBASE/work/roots/json/"$'two\nlines'
      End

      It "$1"
        link=$work/roots/json/$2
        ln -sfn "$work/holder" "$link"
        registered "$3"
        When run reconcile file "$link"
        The status should be success
        The output should include 'Reconciling'
        Assert called 'nix-store --realise'
      End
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
      export RECONCILER_RELOAD='cp -- "$CALLS" reload.log; readlink -- "$baseLink" >>reload.log'
    }

    # Whether what the merge leaves once it is done was there when `reload` ran.
    ran_last() {
      grep -q '^config-graft ' reload.log || return
      grep -qxF "$work/record" reload.log || return
      [ "$1" != domain ] || grep -q '^defaults import' reload.log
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
      ! grep -q '^config-graft ' "$CALLS" && recorded "$work/record"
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
      RECONCILER_RELOAD+='; exit 7'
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
      echo true >app.com.example.App
      export RECONCILER_POST_GRAFT='exit 4'
      When run reconcile darwinFile
      The status should equal 4
      The output should include 'Reconciling'
      Assert [ "$(grep -n '^reload$' "$CALLS" | cut -d: -f1)" -lt "$(grep -n '^open ' "$CALLS" | cut -d: -f1)" ]
    End
  End

  It 'fails an entry whose BASE cannot be recorded'
    baseRecord=/record
    tool ln <<<'exit 6'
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
    The line 3 of output should equal 'config-graft: would run mkdir -p -- .'
    The line 4 of output should equal 'config-graft: would run ln -sfn -- /record ./.link.new'
    The line 5 of output should equal 'config-graft: would run mv -fT -- ./.link.new link'
    The line 6 of output should equal 'config-graft: Would run reloadPhase for app.json'
    The lines of output should equal 6
    Assert recorded holder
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
      Assert recorded holder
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

    Describe "a hook's command as the user of the service"
      BeforeEach 'releasing'
      releasing() { export RECONCILER_RELEASE='asServiceUser touch released'; }

      It 'does not run when the start fails before that user is known, and says so'
        STUB_SERVICE=
        RECONCILER_RELEASE+=' || echo refused'
        When run reconcile unit link
        The status should equal 1
        The output should equal refused
        The line 1 of stderr should include 'systemctl cannot ask systemd for its user'
        The line 2 of stderr should equal "config-graft: warning: Did not run this for app.json, as the start of app failed before the service's user was known: touch released"
        Assert test ! -e released
      End

      It 'runs after a merge that failed'
        export STUB_FAILS=$work/copy-desired
        When run reconcile unit link
        The status should equal 3
        The output should include 'Reconciling'
        The stderr should include 'stub: refused'
        Assert test -e released
        Assert called '-- touch released'
      End

      It 'runs for a root service in no group of its own, as root'
        STUB_SERVICE=$(service '' '[not set]' '[not set]')
        When run reconcile unit link
        The status should be success
        The output should include 'Reconciling'
        Assert test -e released
        Assert not_called setpriv
      End

      It 'runs on a dry run, which asks for no user'
        When run reconcile unit link --dry-run
        The status should be success
        The output should include 'Reconciling'
        Assert test -e released
        Assert not_called setpriv
      End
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
      fails_to_record() { tool ln <<<'[ "$1" != -sfn ] || exit 6; PATH=$SPEC_BASE_PATH ln "$@"'; }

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
      Assert test ! -L link
      Assert no_copies
    End

    It 'records a DESIRED in the store, and drops the basePath an earlier one left'
      applied_outside
      recorded_outside
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert recorded "$work/record"
      Assert test ! -e "$basePath"
    End

    It 'keeps a DESIRED outside the store at basePath, which only root can read'
      outside
      When run reconcile unit link
      The status should be success
      The output should include 'Reconciling'
      Assert recorded "$work/record"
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
      The output should include "ln -sfn -- $work/record ./.link.new"
      Assert recorded holder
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
