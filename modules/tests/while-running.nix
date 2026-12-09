# `whileRunning.skip` and `whileRunning.restart`, against stub `pgrep`,
# `osascript` and `open`.
{ t }:
let
  inherit (t)
    configGraftLib
    directoryFlags
    directoryReconcile
    domainEntry
    domainScript
    entry
    filePlan
    fileReconcile
    formatsByName
    hostPkgs
    lib
    package
    pkgs
    scenario
    script
    scriptOn
    stubPgrep
    whileRunning
    ;

  # A file entry's script with `whileRunning.restart` set, as `user` would run it
  # (null for home-manager).
  restartScript =
    user:
    fileReconcile {
      inherit lib pkgs;
      format = {
        name = "plist";
      };
      entry = entry { whileRunning.restart = [ "com.example.First" ]; };
      desired = "/desired.plist";
      target = "/target.plist";
      restartUser = user;
    };

  # The messages of the `whileRunning.restart` assertions that fail for one entry
  # that sets it.
  restartFailures =
    {
      darwin ? true,
      needsUser ? false,
      restartUser ? null,
    }:
    map (a: a.message) (
      builtins.filter (a: !a.assertion) (
        configGraftLib.mkEntryAssertions {
          inherit lib needsUser restartUser;
          pkgs = hostPkgs darwin;
          fileGroups = [
            {
              format = formatsByName.plist;
              plans = [
                (filePlan {
                  inherit lib;
                  pkgs = hostPkgs darwin;
                  format = formatsByName.plist;
                  entry = entry { whileRunning.restart = [ "com.example.First" ]; };
                  name = "probe";
                  option = "environment.managedPlist";
                })
              ];
            }
          ];
          directoryPlans = [ ];
          basePlans = [ ];
        }
      )
    );

  # `whileRunning.skip` on each kind of entry, against the stub `pgrep`: 0 (a
  # match) or 2 (pgrep failed) for either name must skip the entry, leave its
  # target alone and name the process that decided it; 1 (no match) for both
  # must reconcile it.
  watched = [
    "MeetingBar"
    "Other App"
  ];

  fileScenario = scenario "running-file-scenario" (fileReconcile {
    inherit lib pkgs;
    format = {
      name = "json";
    };
    entry = entry {
      inherit package;
      whileRunning.skip = watched;
    };
    desired = pkgs.writeText "desired.json" ''{"a": 1}'';
    target = "target.json";
    commands.pgrep = stubPgrep;
  });

  runningDomainScenario = scenario "running-cfprefsd-scenario" (
    domainScript (domainEntry // { whileRunning = whileRunning { skip = watched; }; })
  );

  directoryScenario = scenario "running-directory-scenario" (directoryReconcile {
    inherit lib pkgs;
    entry = {
      inherit package;
      source = pkgs.runCommand "running-directory-source" { } ''
        mkdir $out
        echo managed > $out/managed.txt
      '';
      manageRoot = false;
      noOwner = true;
      xattrs = "none";
      whileRunning = whileRunning { skip = watched; };
    };
    target = "target-dir";
    commands.pgrep = stubPgrep;
  });

  # The pgrep pattern `whileRunning.skip` builds at run time, for each name, must
  # be what `lib.escapeRegex` makes of it: the whole name on macOS, whose pgrep
  # matches the basename of argv[0] in full, and its first 15 bytes on Linux,
  # whose pgrep matches the kernel comm. The names hold every character the
  # escape touches and some it must leave alone, a space, a quote, a trailing
  # newline, and non-ASCII text, one name cut through the middle of a character.
  # The stub pgrep logs each pattern and reports nothing running.
  patternNames = [
    "Long.Process-Name.App"
    "a\\b[c{d(e)f^g$h?i*j+k|l.m]n}o"
    "Other App"
    "it's"
    "Trailing\n"
    "short"
    "abcdefghijklmn${builtins.fromJSON ''"\u00fc"''}x"
    "${builtins.fromJSON ''"\u00dcn\u00efc\u00f6d\u00e9"''}-Prozess-Name"
  ];

  patternRuns =
    let
      loggingPgrep = pkgs.writeShellScript "logging-pgrep" ''
        printf '%s\n' "$3" >> patterns
        exit 1
      '';
      expected =
        darwin:
        pkgs.writeText "expected-patterns" (
          lib.concatMapStrings (
            name: lib.escapeRegex (if darwin then name else builtins.substring 0 15 name) + "\n"
          ) patternNames
        );
      guarded =
        darwin:
        fileReconcile {
          inherit lib;
          pkgs = hostPkgs darwin;
          format = {
            name = "json";
          };
          entry = entry { whileRunning.skip = patternNames; };
          desired = "/desired.json";
          target = "/target.json";
          commands.pgrep = loggingPgrep;
        };
      check = darwin: ''
        rm -f patterns reconciled
        run() { touch reconciled; }
        _i() { :; }
        _prev=""
        ${guarded darwin}
        cmp patterns ${expected darwin} \
          || { echo "patterns (darwin=${lib.boolToString darwin}) differ:"; diff patterns ${expected darwin}; exit 1; }
        [ -e reconciled ] || { echo "nothing was running, yet the entry was skipped"; exit 1; }
      '';
    in
    pkgs.runCommand "config-graft-module-skip-patterns" { } ''
      # An activation runs in the user's locale; the cut must still be in bytes.
      export LC_ALL=C.UTF-8
      ${check true}
      ${check false}
      echo "whileRunning.skip patterns ok" > $out
    '';

  runningRuns =
    pkgs.runCommand "config-graft-module-skip-while-running"
      {
        nativeBuildInputs = [ pkgs.libplist ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log STUB_EXPORT=existing
        printf '<plist version="1.0"><dict><key>appOwned</key><string>x</string></dict></plist>' > existing.xml
        plistutil -f bin -i existing.xml -o existing.plist

        fail() { echo "$1 (pgrep=$STUB_FIRST:$STUB_SECOND strict=$STRICT)"; cat out; exit 1; }
        for STRICT in 1 0; do
          for statuses in 0:1 2:1 1:0 1:2 1:1; do
            STUB_FIRST=''${statuses%:*} STUB_SECOND=''${statuses#*:}
            export STRICT STUB_FIRST STUB_SECOND
            rm -rf target.json target-dir imported.plist log pgrep.log out
            echo '{"app": true}' > target.json
            mkdir target-dir
            echo app > target-dir/app.txt

            for run in ${fileScenario} ${runningDomainScenario} ${directoryScenario}; do
              status=0
              "$run" >> out 2>&1 || status=$?
              [ "$status" = 0 ] || fail "$run exited $status"
            done
            [ "$(grep -c "reached the next entry" out)" = 3 ] || fail "a script stopped short"

            if [ "$statuses" = 1:1 ]; then
              grep -q '"a"' target.json || fail "the file entry was not reconciled"
              [ -e imported.plist ] || fail "the domain entry was not reconciled"
              [ -e target-dir/managed.txt ] || fail "the directory entry was not reconciled"
              [ "$(grep -c -- '-x -- Other App' pgrep.log)" = 3 ] \
                || fail "not every name was looked for"
              continue
            fi

            [ "$(cat target.json)" = '{"app": true}' ] || fail "the file entry was touched"
            [ ! -e log ] || fail "defaults ran for a skipped domain entry"
            [ ! -e target-dir/managed.txt ] || fail "the directory entry was touched"
            [ "$(grep -c "Skipping" out)" = 3 ] || fail "a skip went unreported"
            if [ "$STUB_FIRST" = 1 ]; then
              name="Other App" status=$STUB_SECOND
            else
              name=MeetingBar status=$STUB_FIRST
              [ "$(grep -c -- '-x -- Other App' pgrep.log)" = 0 ] \
                || fail "pgrep was asked again after a match"
            fi
            if [ "$status" = 0 ]; then
              expected="Skipping com.example.app: $name is running"
            else
              expected="Skipping target.json: pgrep exited $status looking for $name"
            fi
            grep -qF "warning: $expected" out || fail "no \"$expected\" warning"
          done
        done
        echo "whileRunning.skip ok" > $out
      '';

  # `whileRunning.restart` against stub `osascript`, `open` and `sleep` (never the
  # real ones). Each app's running state is a file the stubs share: `osascript`
  # answers `is running` from it (or fails, `queryfails`, or fails as an app that
  # is not installed does, `notinstalled`, -1728) and, told to quit, clears it
  # (`ok`), leaves it set (`stuck`), clears it but reports the reply timing out
  # (`slow`, -1712) or the connection dropping (`dies`, -609), keeps answering
  # `true` from the first check after the quit and while the poll sleeps between
  # checks, then exits at the first check not preceded by a sleep (`late`: after
  # the poll gives up, by either bound), or refuses with the Automation error
  # (`denied`), per app; `open` sets it again and logs the relaunch. The stub
  # `sleep` only marks that a sleep happened.
  stubOsascript = pkgs.writeShellScript "stub-osascript" ''
    script="$*"
    id=''${script#*application id \"}
    id=''${id%%\"*}
    echo "$script" >> "$STUB_DIR/osascript.log"
    case "$id" in
      com.example.First) mode=$STUB_QUIT_FIRST ;;
      *) mode=$STUB_QUIT_SECOND ;;
    esac
    case "$script" in
      *"is running"*)
        if [ "$mode" = queryfails ]; then
          echo "execution error: Connection is invalid. (-609)" >&2
          exit 1
        fi
        if [ "$mode" = notinstalled ]; then
          # As macOS prints it, curly apostrophe (U+2019) and all.
          printf 'syntax error: Can\342\200\231t get application id "%s". (-1728)\n' "$id" >&2
          exit 1
        fi
        echo "warning: noise on stderr" >&2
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
        esac
        ;;
    esac
  '';

  stubOpen = pkgs.writeShellScript "stub-open" ''
    echo "$*" >> "$STUB_DIR/open.log"
    echo true > "$STUB_DIR/app.''${*: -1}"
  '';

  restartScenario = scenario "restart-scenario" (fileReconcile {
    inherit lib pkgs;
    format = {
      name = "json";
    };
    entry = entry {
      inherit package;
      whileRunning = {
        skip = [ "MeetingBar" ];
        restart = [
          "com.example.First"
          "com.example.Second"
        ];
        quitTimeout = 1;
      };
    };
    desired = pkgs.writeText "desired.json" ''{"a": 1}'';
    target = "target.json";
    commands = {
      pgrep = stubPgrep;
      osascript = stubOsascript;
      open = stubOpen;
      sleep = pkgs.writeShellScript "stub-sleep" ''touch "$STUB_DIR/slept"'';
    };
  });

  # One case per line: name, then each app's state before the run and how it
  # answers a quit, then what must happen. `relaunched` lists the apps `open` must
  # be called for, `grafted` whether the target was reconciled, and `warning` a
  # substring the skip warning must carry (`-` for no warning).
  restartRuns =
    pkgs.runCommand "config-graft-module-restart"
      {
        nativeBuildInputs = [ pkgs.jq ];
      }
      ''
        export STUB_DIR=$PWD STUB_FIRST=1 STUB_SECOND=1
        fail() { echo "$1 ($case strict=$STRICT)"; cat out; exit 1; }
        while read -r case first second quitFirst quitSecond target grafted relaunched warning; do
          for STRICT in 1 0; do
            export STRICT STUB_QUIT_FIRST=$quitFirst STUB_QUIT_SECOND=$quitSecond
            rm -f osascript.log open.log pgrep.log out late.* slept
            echo "$first" > app.com.example.First
            echo "$second" > app.com.example.Second
            if [ "$target" = bad ]; then echo 'not json' > target.json; else echo '{"app": true}' > target.json; fi
            [ "$case" = skip ] && export STUB_FIRST=0 || export STUB_FIRST=1
            [ "$case" = dryRun ] && export DRY_RUN=1 || unset DRY_RUN

            status=0
            ${restartScenario} > out 2>&1 || status=$?
            if [ "$target" = bad ] && [ "$STRICT" = 1 ]; then
              [ "$status" != 0 ] || fail "a failed reconcile did not fail the activation"
            else
              [ "$status" = 0 ] || fail "the scenario exited $status"
              grep -q "reached the next entry" out || fail "the script stopped short"
            fi

            if [ "$grafted" = yes ]; then
              [ "$(jq -r .a target.json)" = 1 ] || fail "the entry was not reconciled"
            elif [ "$target" = good ]; then
              [ "$(cat target.json)" = '{"app": true}' ] || fail "a skipped entry was reconciled"
            fi

            touch open.log
            actual=$(sed 's/^-g -b com\.example\.//' open.log | paste -sd , -)
            [ "''${actual:--}" = "$relaunched" ] || fail "relaunched ''${actual:--}, not $relaunched"

            if [ "$warning" = - ]; then
              ! grep -q "warning: Skipping" out || fail "skipped without cause"
            else
              grep -qF "''${warning//_/ }" out || fail "no warning carrying \"''${warning//_/ }\""
            fi
            case "$case:$first:$second" in
              skip:* | dryRun:* | *:false:false)
                ! grep -q "to quit" osascript.log 2>/dev/null || fail "asked an app to quit"
                ;;
              notInstalled:*)
                ! grep -q 'First" to quit' osascript.log || fail "asked an app that is not installed to quit"
                ;;
              firstStuck:* | queryFails:*)
                ! grep -q 'Second" to quit' osascript.log || fail "went on to Second after First was blocked"
                ;;
            esac
            if [ "$case" = queryFails ]; then
              grep -qF "(-609)" out || fail "the failed check's stderr was not shown"
            fi
            [ "$case" != skip ] || [ ! -e osascript.log ] || fail "restart ran after a skip"
          done
        done <<'CASES'
        quits true true ok ok good yes First,Second -
        notRunning false false ok ok good yes - -
        oneRunning false true ok ok good yes Second -
        timesOut true true ok stuck good no First com.example.Second_did_not_quit_within_1_second
        firstStuck true true stuck ok good no - com.example.First_did_not_quit_within_1_second
        slowReply true false slow ok good yes First -
        dies true false dies ok good no First asking_com.example.First_to_quit_failed
        lateExit true false late ok good no First com.example.First_did_not_quit_within_1_second
        denied true true ok denied good no First Privacy_&_Security_>_Automation
        queryFails true true queryfails ok good no - could_not_tell_whether_com.example.First_is_running
        notInstalled true true notinstalled ok good yes Second -
        graftFails true false ok ok bad no First -
        skip true true ok ok good no - MeetingBar_is_running
        dryRun true true ok ok good yes - -
        CASES
        echo "whileRunning.restart ok" > $out
      '';
in
{
  inherit
    stubOpen
    stubOsascript
    restartScript
    restartFailures
    watched
    fileScenario
    runningDomainScenario
    directoryScenario
    patternNames
    patternRuns
    runningRuns
    restartScenario
    restartRuns
    ;

  cases = [
    {
      name = "an entry without whileRunning.skip looks for no process";
      expected = false;
      actual =
        lib.hasInfix "pgrep" (script { })
        || lib.hasInfix "pgrep" (script {
          cfprefsdDomain = "com.example.app";
        })
        || lib.hasInfix "pgrep" (directoryFlags { });
    }
    {
      name = "an entry without whileRunning.restart quits nothing";
      expected = false;
      actual =
        lib.hasInfix "osascript" (script { })
        || lib.hasInfix "osascript" (script {
          cfprefsdDomain = "com.example.app";
        })
        || lib.hasInfix "osascript" (directoryFlags { });
    }
    {
      # nix-darwin's own pattern for acting as `system.primaryUser`.
      name = "a system restart quits and relaunches as system.primaryUser";
      expected = true;
      actual =
        let
          asAlice = ''/bin/launchctl asuser "$(/usr/bin/id -u -- alice)" /usr/bin/sudo --user=alice -- '';
          systemScript = restartScript "alice";
        in
        lib.hasInfix "${asAlice}/usr/bin/osascript -e 'application id \"com.example.First\" is running'" systemScript
        && lib.hasInfix "${asAlice}/usr/bin/osascript -e 'with timeout of 10 seconds' -e 'tell application id \"com.example.First\" to quit'" systemScript
        && lib.hasInfix "${asAlice}/usr/bin/open -g -b com.example.First" systemScript
        && !(lib.hasInfix "DRY_RUN" systemScript);
    }
    {
      name = "a home-manager restart runs osascript and open as the activating user";
      expected = true;
      actual =
        let
          homeScript = restartScript null;
        in
        !(lib.hasInfix "launchctl" homeScript)
        && lib.hasInfix "/usr/bin/open -g -b com.example.First" homeScript
        && lib.hasInfix "[[ -v DRY_RUN ]]" homeScript;
    }
    {
      # Once, for the platform: NixOS has no system.primaryUser to point at.
      name = "restart on a non-Darwin host is rejected";
      expected = 1;
      actual = builtins.length (restartFailures {
        darwin = false;
        needsUser = true;
      });
    }
    {
      name = "a system restart without system.primaryUser is rejected";
      expected = 1;
      actual = builtins.length (restartFailures {
        needsUser = true;
      });
    }
    {
      name = "a system restart with system.primaryUser is accepted";
      expected = 0;
      actual = builtins.length (restartFailures {
        needsUser = true;
        restartUser = "alice";
      });
    }
    {
      name = "a home-manager restart needs no user";
      expected = 0;
      actual = builtins.length (restartFailures { });
    }
    {
      # What each pattern holds is `patternRuns`' to check; this is which pgrep.
      name = "macOS runs /usr/bin/pgrep and Linux procps' pgrep";
      expected = true;
      actual =
        let
          linuxScript = scriptOn false { whileRunning.skip = [ "App" ]; };
        in
        lib.hasInfix "/usr/bin/pgrep -x -- " (scriptOn true { whileRunning.skip = [ "App" ]; })
        && lib.hasInfix (builtins.unsafeDiscardStringContext "${pkgs.procps}/bin/pgrep -x -- ") linuxScript
        && !(lib.hasInfix "/usr/bin/pgrep" linuxScript);
    }
  ];
}
