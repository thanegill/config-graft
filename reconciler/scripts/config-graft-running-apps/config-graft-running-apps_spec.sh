Include reconciler/scripts/spec_helper.sh

Describe 'config-graft-running-apps'
  # From the dev shell, at the repository root:
  #   d=$PWD/reconciler/scripts/config-graft-running-apps
  #   CONFIG_GRAFT_RUNNING_APPS_SH=$d/config-graft-running-apps.sh \
  #     shellspec --shell bash "$d/config-graft-running-apps_spec.sh"
  sut="${CONFIG_GRAFT_RUNNING_APPS_SH:?set by the config-graft-running-apps checkPhase}"

  # Every tool the guard runs is a stub (never the real pgrep, osascript or open),
  # named stub-<tool> so none shadows a tool shellspec itself runs.
  # Each app's running state is a file the stubs share: `osascript` answers `is
  # running` from it (or fails, `queryfails`, or fails as an app that is not
  # installed does, `notinstalled`, -1728) and, told to quit, clears it (`ok`),
  # leaves it set (`stuck`), clears it but reports the reply timing out (`slow`,
  # -1712) or the connection dropping (`dies`, -609), keeps answering `true` from
  # the first check after the quit and while the poll sleeps between checks, then
  # exits at the first check not preceded by a sleep (`late`: after the poll gives
  # up, by either bound), refuses with the Automation error (`denied`, -1743, or
  # `consent`, -1744), replies only after two seconds and stays up (`slowstuck`),
  # or exits and then fails every check after the poll's (`vanishes`), per app; it
  # keeps the quit list as it was when an app was asked, in `listed.<id>`;
  # it says loginwindow runs unless $STUB_NO_SESSION, as a session that sees no
  # app would, and $STUB_ODD_ANSWER in place of any app's answer;
  # `open` sets it again, or fails with $STUB_OPEN_FAILS. `sleep` only marks that
  # a sleep happened. `pgrep` logs each pattern, warns on stderr as procps does,
  # and matches $PGREP_RUNNING, or fails on $PGREP_FAILS.
  setup() {
    STUB_DIR="$SHELLSPEC_TMPBASE/apps"
    rm -rf "$STUB_DIR"
    mkdir -p "$STUB_DIR"
    QUIT_LIST="$STUB_DIR/quit-list"
    export STUB_DIR STUB_QUIT_FIRST=ok STUB_QUIT_SECOND=ok
    unset STUB_OPEN_FAILS STUB_NO_SESSION STUB_ODD_ANSWER PGREP_RUNNING PGREP_FAILS
    stub_tool stub-osascript <<'STUB'
script="$*"
id=${script#*application id \"}
id=${id%%\"*}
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
        echo polling > "$STUB_DIR/late.$id"
      elif ! rm "$STUB_DIR/slept" 2>/dev/null; then
        echo false > "$STUB_DIR/app.$id"
      fi
    fi
    cat "$STUB_DIR/app.$id"
    ;;
  *"to quit"*)
    cp "$STUB_DIR/quit-list" "$STUB_DIR/listed.$id" 2>/dev/null || : > "$STUB_DIR/listed.$id"
    case "$mode" in
      ok) echo false > "$STUB_DIR/app.$id" ;;
      stuck) ;;
      slow)
        echo false > "$STUB_DIR/app.$id"
        echo "execution error: AppleEvent timed out. (-1712)" >&2
        exit 1
        ;;
      dies)
        echo false > "$STUB_DIR/app.$id"
        echo "execution error: Connection is invalid. (-609)" >&2
        exit 1
        ;;
      late) echo quit > "$STUB_DIR/late.$id" ;;
      denied)
        echo "execution error: Not authorized to send Apple events to $id. (-1743)" >&2
        exit 1
        ;;
      consent)
        echo "execution error: Not authorized to send Apple events to $id. (-1744)" >&2
        exit 1
        ;;
      slowstuck) sleep 2 ;;
      vanishes)
        echo false > "$STUB_DIR/app.$id"
        touch "$STUB_DIR/quit.$id"
        ;;
    esac
    ;;
esac
STUB
    stub_tool stub-open <<'STUB'
if [ -n "${STUB_OPEN_FAILS:-}" ]; then exit 1; fi
echo true > "$STUB_DIR/app.${*: -1}"
STUB
    stub_tool stub-sleep <<'STUB'
touch "$STUB_DIR/slept"
STUB
    stub_tool stub-pgrep <<'STUB'
printf '%s\n' "$3" >> "$STUB_DIR/patterns"
echo 'pgrep: pattern that searches for process name longer than 15 characters will result in zero matches' >&2
if [ "$3" = "${PGREP_RUNNING:-}" ]; then exit 0; fi
if [ "$3" = "${PGREP_FAILS:-}" ]; then exit 2; fi
exit 1
STUB
    stub_tool stub-launchctl <<'STUB'
shift 2
exec "$@"
STUB
    stub_tool stub-sudo <<'STUB'
shift 2
exec "$@"
STUB
    stub_tool stub-id <<'STUB'
echo 501
STUB
    CONFIG_GRAFT_OSASCRIPT=$(command -v stub-osascript)
    CONFIG_GRAFT_OPEN=$(command -v stub-open)
    CONFIG_GRAFT_SLEEP=$(command -v stub-sleep)
    CONFIG_GRAFT_LAUNCHCTL=$(command -v stub-launchctl)
    CONFIG_GRAFT_SUDO=$(command -v stub-sudo)
    CONFIG_GRAFT_ID=$(command -v stub-id)
    export CONFIG_GRAFT_OSASCRIPT CONFIG_GRAFT_OPEN CONFIG_GRAFT_SLEEP \
      CONFIG_GRAFT_LAUNCHCTL CONFIG_GRAFT_SUDO CONFIG_GRAFT_ID
  }
  BeforeEach 'setup'

  running_apps() { run_script "$sut" "$@"; }

  # The process names that pattern examples look for, NUL-separated in a file so
  # a trailing newline survives: every character the escape touches and some it
  # must leave alone, a space, a quote, a trailing newline, and non-ASCII text,
  # one name cut by Linux's 15 bytes through the middle of a character.
  names() {
    printf '%s\0' 'Long.Process-Name.App' 'a\b[c{d(e)f^g$h?i*j+k|l.m]n}o' 'Other App' "it's" \
      "$(printf 'Trailing\nx')" 'short' "$(printf 'abcdefghijklmn\303\274x')" \
      "$(printf '\303\234n\303\257c\303\266d\303\251-Prozess-Name')"
  }

  skipAll() {
    local name args=()
    while IFS= read -r -d '' name; do
      [ "$name" = "$(printf 'Trailing\nx')" ] && name=${name%x}
      args+=("$name")
    done < <(names)
    skip_names "${args[@]}"
  }

  skip_names() {
    running_apps skip --entry app.json --pgrep "$(command -v stub-pgrep)" --name-limit 15 -- "$@"
  }

  # What `lib.escapeRegex` makes of each name cut to 15 bytes, one per line as the
  # stub pgrep logs them. running-apps.nix's escapeRegex case holds nixpkgs to the
  # ASCII ones that no cut touches; change both together.
  expectedPatterns() {
    printf '%s\n' 'Long\.Process-Na' 'a\\b\[c\{d\(e\)f\^g\$h' 'Other App' "it's" \
      "$(printf 'Trailing\n.')" 'short' "$(printf 'abcdefghijklmn\303')" \
      "$(printf '\303\234n\303\257c\303\266d\303\251-Pro')" | sed 's/^\.$//'
  }

  Describe 'skip by process name'
    It 'lets the entry go ahead while nothing runs, looking for every name'
      When call skip_names MeetingBar 'Other App'
      The status should be success
      The stderr should equal ''
      The contents of file "$STUB_DIR/patterns" should equal "$(printf 'MeetingBar\nOther App')"
    End

    It 'skips the entry when the first name runs, without looking for the second'
      export PGREP_RUNNING=MeetingBar
      When call skip_names MeetingBar 'Other App'
      The status should equal 1
      The stderr should equal 'config-graft: warning: Skipping app.json: MeetingBar is running (skipIfRunning)'
      The contents of file "$STUB_DIR/patterns" should equal 'MeetingBar'
    End

    It 'skips the entry when a later name runs'
      export PGREP_RUNNING='Other App'
      When call skip_names MeetingBar 'Other App'
      The status should equal 1
      The stderr should equal 'config-graft: warning: Skipping app.json: Other App is running (skipIfRunning)'
    End

    It 'skips the entry when pgrep fails, naming its status'
      export PGREP_FAILS='Other App'
      When call skip_names MeetingBar 'Other App'
      The status should equal 1
      The stderr should equal 'config-graft: warning: Skipping app.json: could not tell whether Other App is running: pgrep exited 2 (skipIfRunning)'
    End

    # An activation runs in the user's locale; the cut must still be in bytes.
    It 'looks for what lib.escapeRegex makes of each name, cut to 15 bytes'
      export LC_ALL=C.UTF-8
      When call skipAll
      The status should be success
      The contents of file "$STUB_DIR/patterns" should equal "$(expectedPatterns)"
    End
  End

  Describe 'skip by bundle id'
    # The first and second app's running state, or `unknown` for an id macOS does
    # not know and `fails` for a question that fails.
    states() {
      local app state
      for app in First Second; do
        state=$1
        shift
        case $state in
          unknown) declare -gx "STUB_QUIT_${app^^}=notinstalled" ;;
          fails) declare -gx "STUB_QUIT_${app^^}=queryfails" ;;
          *) echo "$state" > "$STUB_DIR/app.com.example.$app" ;;
        esac
      done
    }
    skip_ids() { running_apps skip --entry app.json "$@" -- com.example.First com.example.Second; }
    unknown="config-graft: warning: app.json: macOS knows no app com.example.First, so it counts as not running: it is misspelt, not installed, or a launchd service's label (skipIfRunning)"

    It 'lets the entry go ahead while neither app runs'
      states false false
      When call skip_ids
      The status should be success
      The stderr should equal ''
      Assert called 'stub-osascript -e application id "com.example.Second" is running'
      Assert not_called stub-launchctl
    End

    It 'skips the entry when the first app runs, without asking about the second'
      states true false
      When call skip_ids
      The status should equal 1
      The stderr should equal 'config-graft: warning: Skipping app.json: com.example.First is running (skipIfRunning)'
      Assert not_called 'stub-osascript -e application id "com.example.Second" is running'
    End

    It 'skips the entry when a later app runs'
      states false true
      When call skip_ids
      The status should equal 1
      The stderr should equal 'config-graft: warning: Skipping app.json: com.example.Second is running (skipIfRunning)'
    End

    It 'warns once about an id macOS does not know, and lets the entry go ahead'
      states unknown false
      When call skip_ids
      The status should be success
      The stderr should equal "$unknown"
    End

    It 'still skips for an app that runs after an unknown id'
      states unknown true
      When call skip_ids
      The status should equal 1
      The line 1 of stderr should equal "$unknown"
      The line 2 of stderr should equal 'config-graft: warning: Skipping app.json: com.example.Second is running (skipIfRunning)'
    End

    It 'skips the entry, showing the error, when the question fails'
      states fails false
      When call skip_ids
      The status should equal 1
      The line 1 of stderr should equal 'execution error: Connection is invalid. (-609)'
      The line 2 of stderr should equal 'config-graft: warning: Skipping app.json: could not tell whether com.example.First is running (skipIfRunning)'
    End

    It 'skips the entry on an answer that is neither true nor false'
      states false false
      export STUB_ODD_ANSWER=maybe
      When call skip_ids
      The status should equal 1
      The stderr should include 'could not tell whether com.example.First is running (skipIfRunning)'
    End

    Describe 'from a session that sees no app'
      Parameters
        false
        unknown
      End

      It "skips the entry rather than take $1 for an answer"
        states "$1" false
        export STUB_NO_SESSION=1
        When call skip_ids
        The status should equal 1
        The line 1 of stderr should equal 'config-graft: warning: No app can be seen from here; run the activation from a session at the screen, not over ssh'
        The line 2 of stderr should equal 'config-graft: warning: Skipping app.json: could not tell whether com.example.First is running (skipIfRunning)'
      End
    End

    Describe "as --as-user's user"
      Parameters
        false 0
        true 1
        unknown 0
        fails 1
      End

      It "asks through launchctl asuser and sudo, and takes $1 as it would its own"
        states "$1" false
        When call skip_ids --as-user alice
        The status should equal "$2"
        if [ "$1" != false ]; then
          The stderr should include 'com.example.First'
        fi
        Assert called 'stub-launchctl asuser 501 '"$CONFIG_GRAFT_SUDO"' --user=alice -- '"$CONFIG_GRAFT_OSASCRIPT"' -e application id "com.example.First" is running'
      End
    End
  End

  # quit, then the reconcile when it lets it, then relaunch, as the snippet runs
  # them, for First and Second; `grafted` marks the reconcile.
  cycle() {
    local status=0
    running_apps quit --entry app.json --quit-list "$QUIT_LIST" --quit-timeout 1 "$@" \
      -- com.example.First com.example.Second || status=$?
    [ "$status" -ne 0 ] || touch "$STUB_DIR/grafted"
    running_apps relaunch --entry app.json --quit-list "$QUIT_LIST" "${@:1:2}"
    return "$status"
  }

  relaunched() {
    sed -n 's/^stub-open -g -b com\.example\.//p' "$CALLS" | paste -sd , -
  }

  asked() { grep -qF "application id \"com.example.$1\" to quit" "$CALLS"; }
  notAsked() { ! asked "$1"; }

  Describe 'quit and relaunch'
    Describe 'each case'
      # One case per line: name, each app's state before the run and how it answers
      # a quit, then the quit's status, whether the reconcile ran, the apps `open`
      # relaunched, and what the skip warning carries (`-` for none).
      Parameters
        quits true true ok ok 0 yes First,Second -
        notRunning false false ok ok 0 yes '' -
        oneRunning false true ok ok 0 yes Second -
        timesOut true true ok stuck 1 no First 'com.example.Second did not quit within 1 second'
        firstStuck true true stuck ok 1 no '' 'com.example.First did not quit within 1 second'
        slowReply true false slow ok 0 yes First -
        dies true false dies ok 1 no First 'asking com.example.First to quit failed: execution error: Connection is invalid. (-609)'
        lateExit true false late ok 1 no First 'com.example.First did not quit within 1 second'
        denied true true ok denied 1 no First 'not allowed to ask com.example.Second to quit; allow it under Privacy & Security > Automation'
        queryFails true true queryfails ok 1 no '' 'could not tell whether com.example.First is running'
        notInstalled true true notinstalled ok 0 yes Second -
        consent true true ok consent 1 no First 'not allowed to ask com.example.Second to quit; allow it under Privacy & Security > Automation'
        vanishes true false vanishes ok 0 yes First -
      End

      It "handles $1"
        echo "$2" > "$STUB_DIR/app.com.example.First"
        echo "$3" > "$STUB_DIR/app.com.example.Second"
        export STUB_QUIT_FIRST=$4 STUB_QUIT_SECOND=$5
        When call cycle
        The status should equal "$6"
        if [ "$7" = yes ]; then
          Assert test -e "$STUB_DIR/grafted"
        else
          Assert test ! -e "$STUB_DIR/grafted"
        fi
        Assert test "$(relaunched)" = "$8"
        if [ "$9" = - ]; then
          The stderr should not include 'warning: Skipping'
        else
          The stderr should include "config-graft: warning: Skipping app.json: $9 (restartIfChanged)"
        fi
        if [ "$1" = notRunning ] || [ "$1" = notInstalled ]; then
          Assert notAsked First
        fi
        if [ "$1" = firstStuck ] || [ "$1" = queryFails ]; then
          Assert notAsked Second
        fi
        if [ "$1" = queryFails ]; then
          The stderr should include '(-609)'
        fi
        if [ "$1" = notInstalled ]; then
          The stderr should equal "config-graft: warning: app.json: macOS knows no app com.example.First, so it counts as not running: it is misspelt, not installed, or a launchd service's label (restartIfChanged)"
        fi
      End
    End

    It 'warns about an id macOS does not know on a dry run too'
      echo false > "$STUB_DIR/app.com.example.Second"
      export STUB_QUIT_FIRST=notinstalled
      When call cycle --dry-run
      The status should be success
      The stderr should include 'macOS knows no app com.example.First'
    End

    It 'skips the entry from a session that sees no app'
      echo false > "$STUB_DIR/app.com.example.First"
      export STUB_NO_SESSION=1
      When call cycle
      The status should equal 1
      The stderr should include 'could not tell whether com.example.First is running (restartIfChanged)'
      Assert test ! -e "$STUB_DIR/grafted"
    End

    It 'asks nothing to quit on a dry run, only saying what it would quit'
      echo true > "$STUB_DIR/app.com.example.First"
      echo false > "$STUB_DIR/app.com.example.Second"
      When call cycle --dry-run
      The status should be success
      The output should equal 'config-graft: Would quit com.example.First and relaunch it after the reconcile'
      Assert test -e "$STUB_DIR/grafted"
      Assert notAsked First
      Assert test "$(relaunched)" = ''
    End

    It "asks as --as-user's user, through launchctl asuser and sudo"
      echo true > "$STUB_DIR/app.com.example.First"
      echo false > "$STUB_DIR/app.com.example.Second"
      When call cycle --as-user alice
      The status should be success
      Assert called 'stub-launchctl asuser 501 '"$CONFIG_GRAFT_SUDO"' --user=alice -- '"$CONFIG_GRAFT_OSASCRIPT"' -e with timeout of 1 seconds -e tell application id "com.example.First" to quit'
      Assert called 'stub-launchctl asuser 501 '"$CONFIG_GRAFT_SUDO"' --user=alice -- '"$CONFIG_GRAFT_OPEN"' -g -b com.example.First'
      Assert called 'stub-id -u -- alice'
    End

    It 'warns when a relaunch fails, and still succeeds'
      echo true > "$STUB_DIR/app.com.example.First"
      echo false > "$STUB_DIR/app.com.example.Second"
      export STUB_OPEN_FAILS=1
      When call cycle
      The status should be success
      The stderr should include 'config-graft: warning: Could not relaunch com.example.First after app.json (restartIfChanged)'
    End

    Describe 'a bundle id'
      Parameters:value TeXShop 'org.mozilla.pale moon' com.softube.Console1OSD_Release

      It "may be $1"
        echo true > "$STUB_DIR/app.$1"
        When call running_apps skip --entry app.json -- "$1"
        The status should equal 1
        The stderr should equal "config-graft: warning: Skipping app.json: $1 is running (skipIfRunning)"
      End

      It "is quit and relaunched whole when it is $1"
        echo true > "$STUB_DIR/app.$1"
        restarted() {
          running_apps quit --entry app.json --quit-list "$QUIT_LIST" --quit-timeout 1 -- "$1" || return
          cat "$STUB_DIR/app.$1"
          running_apps relaunch --entry app.json --quit-list "$QUIT_LIST"
          cat "$STUB_DIR/app.$1"
        }
        When call restarted "$1"
        The status should be success
        The line 1 of output should equal false
        The line 2 of output should equal true
        Assert called "stub-open -g -b $1"
      End
    End

    # An interrupt while it replies would otherwise leave it closed.
    It 'lists an app before it asks it to quit'
      echo true > "$STUB_DIR/app.com.example.First"
      When call running_apps quit --entry app.json --quit-list "$QUIT_LIST" --quit-timeout 1 -- com.example.First
      The status should be success
      The contents of file "$STUB_DIR/listed.com.example.First" should equal com.example.First
      The contents of file "$QUIT_LIST" should equal com.example.First
    End

    Describe 'an app it may not ask'
      Parameters:value denied consent

      It "is off the list again when $1, which keeps the ones before it"
        echo true > "$STUB_DIR/app.com.example.First"
        echo true > "$STUB_DIR/app.com.example.Second"
        export STUB_QUIT_SECOND=$1
        When call running_apps quit --entry app.json --quit-list "$QUIT_LIST" --quit-timeout 1 \
          -- com.example.First com.example.Second
        The status should equal 1
        The stderr should include 'not allowed to ask com.example.Second to quit'
        The contents of file "$QUIT_LIST" should equal com.example.First
      End
    End

    It 'relaunches nothing when quit never ran'
      When call running_apps relaunch --entry app.json --quit-list "$QUIT_LIST"
      The status should be success
      Assert not_called stub-open
    End

    # One deadline covers the reply and the poll: a reply that takes longer than
    # the timeout leaves no time to poll.
    It 'gives up at the deadline, however few polls it has made'
      echo true > "$STUB_DIR/app.com.example.First"
      export STUB_QUIT_FIRST=slowstuck
      When call running_apps quit --entry app.json --quit-list "$QUIT_LIST" --quit-timeout 1 -- com.example.First
      The status should equal 1
      The stderr should include 'com.example.First did not quit within 1 second'
      Assert not_called stub-sleep
    End

    # Half-second polls up to the timeout: two for a one-second one.
    It 'polls an app that will not quit every half second until the timeout'
      echo true > "$STUB_DIR/app.com.example.First"
      export STUB_QUIT_FIRST=stuck
      When call running_apps quit --entry app.json --quit-list "$QUIT_LIST" --quit-timeout 1 -- com.example.First
      The status should equal 1
      The stderr should include 'com.example.First did not quit within 1 second'
      Assert test "$(grep -c '^stub-sleep 0.5$' "$CALLS")" = 2
    End

    It 'says seconds, plural, for a longer timeout'
      echo true > "$STUB_DIR/app.com.example.First"
      export STUB_QUIT_FIRST=stuck
      When call running_apps quit --entry app.json --quit-list "$QUIT_LIST" --quit-timeout 2 -- com.example.First
      The status should equal 1
      The stderr should include 'com.example.First did not quit within 2 seconds'
    End
  End

  Describe 'usage'
    Parameters
      'no subcommand'
      'an unknown subcommand' frobnicate --entry x
      'an unknown option' skip --entry x --frobnicate y
      'an option missing its value' skip --entry
      'no entry' skip -- a
      'pgrep without a name limit' skip --entry x --pgrep /p -- a
      'skip without an app' skip --entry x --
      'quit without a quit list' quit --entry x --quit-timeout 1 -- a
      'quit without a timeout' quit --entry x --quit-list /s -- a
      'relaunch without a quit list' relaunch --entry x
    End

    It "refuses $1"
      shift
      When call running_apps "$@"
      The status should equal 2
      The stderr should include 'usage: config-graft-running-apps'
    End
  End
End
