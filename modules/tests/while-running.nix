# `whileRunning.skip` and `whileRunning.restart` as the reconcilers wire them:
# what each entry's reconciler is given, and what runs around the reconcile,
# against stub `pgrep`, `osascript` and `open`. What the guard itself decides is
# its spec's (reconciler/scripts/config-graft-while-running/), and what the guard
# and release phases do with its statuses is theirs (reconciler/tests/phases/).
{ t }:
let
  inherit (t)
    configGraftLib
    darwinSinks
    directoryReconciler
    directoryReconcile
    domainEntry
    domainScript
    entry
    filledEntry
    fileReconciler
    fileReconcile
    formatsByName
    hostPkgs
    lib
    package
    pkgs
    reconcilerOf
    reconcilerOn
    scenario
    stubDefaults
    stubPgrep
    systemSinkEval
    testBaseLink
    testBaseRoot
    whileRunning
    ;

  # A file entry's reconciler with `whileRunning.restart` set, as `user` would run
  # it (null for home-manager), on Darwin, whose extension holds the restart.
  restartReconciler =
    user:
    fileReconciler {
      inherit lib;
      pkgs = hostPkgs true;
      format = {
        name = "plist";
      };
      entry = entry { whileRunning.restart = [ "com.example.First" ]; };
      target = "/target.plist";
      restartUser = user;
    };

  # The messages of the `whileRunning.restart` assertions that fail for one entry
  # that sets it: its reconciler's own, and under `needsUser` those of darwin.nix,
  # with `system.primaryUser` set to `restartUser`.
  restartFailures =
    {
      darwin ? true,
      needsUser ? false,
      restartUser ? null,
    }:
    let
      hostPackages = hostPkgs darwin;
      restart = [ "com.example.First" ];
      systemAssertions =
        (systemSinkEval {
          pkgs = hostPackages;
          platformSinks = darwinSinks;
          modules = [
            (import ../darwin.nix {
              self.packages.${hostPackages.stdenv.hostPlatform.system}.default = package;
            })
            {
              environment.managedPlist.probe = {
                target = "/target.plist";
                settings.a = 1;
                whileRunning = { inherit restart; };
              };
              system.primaryUser = restartUser;
            }
          ];
        }).config.assertions;
      entryAssertions =
        (fileReconciler {
          inherit lib;
          pkgs = hostPackages;
          format = formatsByName.plist;
          entry = entry { whileRunning = { inherit restart; }; };
          target = "/target.plist";
        }).assertions;
    in
    map (a: a.message) (
      builtins.filter (a: !a.assertion) (if needsUser then systemAssertions else entryAssertions)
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

  # Each kind of entry with `whileRunning.skip`, against the stub `pgrep`: a
  # match (0) for the first name must skip the entry, leave its target alone and
  # warn; no match (1) for both must reconcile it; and the script goes on to the
  # next entry either way, with and without errexit.
  runningRuns =
    pkgs.runCommand "config-graft-module-skip-while-running"
      {
        nativeBuildInputs = [ pkgs.libplist ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log STUB_EXPORT=existing STUB_SECOND=1
        printf '<plist version="1.0"><dict><key>appOwned</key><string>x</string></dict></plist>' > existing.xml
        plistutil -f bin -i existing.xml -o existing.plist

        fail() { echo "$1 (pgrep=$STUB_FIRST strict=$STRICT)"; cat out; exit 1; }
        for STRICT in 1 0; do
          for STUB_FIRST in 0 1; do
            export STRICT STUB_FIRST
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

            if [ "$STUB_FIRST" = 1 ]; then
              grep -q '"a"' target.json || fail "the file entry was not reconciled"
              [ -e imported.plist ] || fail "the domain entry was not reconciled"
              [ -e target-dir/managed.txt ] || fail "the directory entry was not reconciled"
              [ "$(grep -c -- '-x -- Other App' pgrep.log)" = 3 ] || fail "not every name was looked for"
            else
              [ "$(cat target.json)" = '{"app": true}' ] || fail "the file entry was touched"
              [ ! -e log ] || fail "defaults ran for a skipped domain entry"
              [ ! -e target-dir/managed.txt ] || fail "the directory entry was touched"
              [ "$(grep -c "MeetingBar is running (whileRunning.skip)" out)" = 3 ] || fail "a skip went unreported"
            fi
          done
        done
        echo "whileRunning.skip ok" > $out
      '';

  # `whileRunning.restart` against stub `osascript`, `open` and `sleep` (never the
  # real ones), reached through the guard's `CONFIG_GRAFT_*` variables. Each app's
  # running state is a file the stubs share: `osascript` answers `is running` from
  # it and, told to quit, clears it (`ok`) or leaves it set (`stuck`), per app,
  # after running `on-quit`, if there is one, which saves as the app would; `open`
  # sets it again and logs the relaunch.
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
      *"is running"*) cat "$STUB_DIR/app.$id" ;;
      *"to quit"*)
        if [ -e "$STUB_DIR/on-quit" ]; then . "$STUB_DIR/on-quit"; fi
        if [ "$mode" = ok ]; then echo false > "$STUB_DIR/app.$id"; fi
        ;;
    esac
  '';

  stubOpen = pkgs.writeShellScript "stub-open" ''
    echo "$*" >> "$STUB_DIR/open.log"
    echo true > "$STUB_DIR/app.''${*: -1}"
  '';

  # On Darwin, whose extension holds the restart, whatever the host.
  restartScenario = scenario "restart-scenario" (fileReconcile {
    inherit lib;
    pkgs = hostPkgs true;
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
    commands.pgrep = stubPgrep;
    honourDryRun = true;
  });

  restartDirectoryScenario = scenario "restart-directory-scenario" (directoryReconcile {
    inherit lib;
    pkgs = hostPkgs true;
    entry = {
      inherit package;
      source = pkgs.writeTextDir "managed.txt" "managed";
      manageRoot = false;
      noOwner = true;
      xattrs = "none";
      whileRunning = whileRunning { restart = [ "com.example.First" ]; };
    };
    target = "target-dir";
    commands.pgrep = stubPgrep;
  });

  # What runs around the reconcile, one case per line: name, each app's state
  # before the run and how it answers a quit, then what must happen. `relaunched`
  # lists the apps `open` must be called for, `grafted` whether the target was
  # reconciled, and `warning` a substring the skip warning must carry (`-` for no
  # warning). `target` is `good`, `bad` (no JSON), `breaks` (an app leaves it so as
  # it quits) or `same` (what the merge would make it); no app is quit for `bad` or
  # `same`. An app saves a key as it quits, which the merge must keep. A reconcile
  # that fails after the quit must still relaunch, and any that fails must fail the
  # activation under errexit and let the next entry run without it. A dry run quits
  # nothing and grafts nothing, as home-manager hands its `DRY_RUN` to both
  # scripts, and says what it would quit only when it would. Then the same for a
  # tree, which a second run leaves alone.
  restartRuns =
    pkgs.runCommand "config-graft-module-restart"
      {
        nativeBuildInputs = [ pkgs.jq ];
      }
      ''
        export STUB_DIR=$PWD STUB_FIRST=1 STUB_SECOND=1
        export CONFIG_GRAFT_OSASCRIPT=${stubOsascript} CONFIG_GRAFT_OPEN=${stubOpen}
        export CONFIG_GRAFT_SLEEP=${pkgs.writeShellScript "stub-sleep" ":"}
        fail() { echo "$1 ($case strict=$STRICT)"; cat out; exit 1; }
        while read -r case first second quitFirst quitSecond target grafted relaunched warning; do
          for STRICT in 1 0; do
            export STRICT STUB_QUIT_FIRST=$quitFirst STUB_QUIT_SECOND=$quitSecond
            rm -f osascript.log open.log pgrep.log out
            echo "$first" > app.com.example.First
            echo "$second" > app.com.example.Second
            rm -f on-quit
            [ "$case" != quits ] || echo "echo '{\"app\": true, \"saved\": 1}' > target.json" > on-quit
            case "$target" in
              good) echo '{"app": true}' > target.json ;;
              breaks)
                echo '{"app": true}' > target.json
                echo "echo 'not json' > target.json" > on-quit
                ;;
              same) echo '{"a": 1, "app": true}' > target.json ;;
              bad) echo 'not json' > target.json ;;
            esac
            [ "$case" = skip ] && export STUB_FIRST=0 || export STUB_FIRST=1
            case "$case" in dry*) export DRY_RUN=1 ;; *) unset DRY_RUN ;; esac

            status=0
            ${restartScenario} > out 2>&1 || status=$?
            if [[ $target == b* && $STRICT = 1 ]]; then
              [ "$status" != 0 ] || fail "a failed reconcile did not fail the activation"
            else
              [ "$status" = 0 ] || fail "the scenario exited $status"
              grep -q "reached the next entry" out || fail "the script stopped short"
            fi

            if [ "$grafted" = yes ]; then
              [ "$(jq -r .a target.json)" = 1 ] || fail "the entry was not reconciled"
              grep -q saved target.json || fail "what an app saved as it quit was lost"
            elif [ "$target" = same ]; then
              [ "$(cat target.json)" = '{"a": 1, "app": true}' ] || fail "an unchanged entry was written"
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
            case "$case" in
              quits | timesOut | graftFails) ;;
              *) ! grep -q "to quit" osascript.log 2>/dev/null || fail "asked an app to quit" ;;
            esac
            if [ "$case" = dryRun ]; then
              grep -q "Would quit com.example.First" out || fail "a dry run did not say what it would quit"
            else
              ! grep -q "Would quit" out || fail "said it would quit an app"
            fi
          done
        done <<'CASES'
        quits true true ok ok good yes First,Second -
        timesOut true true ok stuck good no First com.example.Second_did_not_quit_within_1_second
        graftFails true false ok ok breaks no First -
        cannotMerge true true ok ok bad no - Leaving_target.json_alone,_and_quitting_no_app
        skip true true ok ok good no - MeetingBar_is_running
        dryRun true true ok ok good no - -
        unchanged true true ok ok same no - -
        dryUnchanged true true ok ok same no - -
        CASES

        unset DRY_RUN
        export case=tree STRICT=1
        mkdir target-dir
        for relaunched in 1 0; do
          rm -f osascript.log open.log
          echo true > app.com.example.First
          ${restartDirectoryScenario} > out 2>&1 || fail "the tree was not reconciled"
          touch open.log
          [ -e target-dir/managed.txt ] || fail "the tree lacks its file"
          [ "$(grep -c First open.log)" = "$relaunched" ] || fail "relaunched $(cat open.log), not $relaunched time(s)"
        done
        echo "whileRunning.restart ok" > $out
      '';
  # darwin.nix's system script for the MeetingBar entry docs/nix-modules.md and
  # examples/nix-darwin show, its reconciler given the stub `defaults` and
  # `pgrep` ahead of the tools on PATH by its `reconciler` option.
  meetingBarScript =
    (systemSinkEval {
      inherit pkgs;
      platformSinks = darwinSinks;
      modules = [
        (import ../darwin.nix {
          self.packages.${pkgs.stdenv.hostPlatform.system}.default = package;
        })
        testBaseRoot
        {
          system.primaryUser = "alice";
          environment.managedPlist."/Library/Preferences/leits.MeetingBar.plist" = {
            cfprefsdDomain = "leits.MeetingBar";
            settings = {
              showEventDetails = true;
              menuEventTitleLength = 60;
            };
            whileRunning.restart = [ "leits.MeetingBar" ];
            reconciler = old: {
              runtimeInputs = [
                stubDefaults
                stubPgrep
              ]
              ++ old.runtimeInputs;
            };
          };
        }
      ];
    }).config.environment.managed.activationScript;

  # The MeetingBar example through the system script: the app is quit as
  # `system.primaryUser` (stub `launchctl`, `sudo` and `id`), its system-wide
  # domain exported, merged with the app's own key kept, and imported, and the
  # app relaunched.
  meetingBarRun =
    pkgs.runCommand "config-graft-module-meetingbar"
      {
        nativeBuildInputs = [ pkgs.libplist ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/defaults.log STUB_EXPORT=existing STUB_QUIT_SECOND=ok
        export CONFIG_GRAFT_OSASCRIPT=${stubOsascript} CONFIG_GRAFT_OPEN=${stubOpen}
        export CONFIG_GRAFT_SLEEP=${pkgs.writeShellScript "stub-sleep" ":"}
        export CONFIG_GRAFT_ID=${pkgs.writeShellScript "stub-id" "echo 501"}
        export CONFIG_GRAFT_LAUNCHCTL=${pkgs.writeShellScript "stub-launchctl" ''
          echo "$*" >> "$STUB_DIR/launchctl.log"
          shift 2
          exec "$@"
        ''}
        export CONFIG_GRAFT_SUDO=${pkgs.writeShellScript "stub-sudo" ''
          echo "$*" >> "$STUB_DIR/sudo.log"
          while [ "$1" != -- ]; do shift; done
          shift
          exec "$@"
        ''}
        fail() { echo "$1"; cat out; exit 1; }
        printf '<plist version="1.0"><dict><key>appOwned</key><string>x</string></dict></plist>' > existing.xml
        plistutil -f bin -i existing.xml -o existing.plist
        echo true > app.leits.MeetingBar
        printf '<plist version="1.0"><dict><key>appOwned</key><string>x</string><key>saved</key><true/></dict></plist>' > saved.xml
        plistutil -f bin -i saved.xml -o saved.plist
        echo 'cp saved.plist existing.plist' > on-quit

        ${meetingBarScript} > out 2>&1 || fail "the activation failed"
        grep -qx 'export /Library/Preferences/leits.MeetingBar .*' defaults.log \
          || fail "the system-wide MeetingBar domain was not exported: $(cat defaults.log)"
        plistutil -f xml -i imported.plist -o imported.xml
        grep -A1 '<key>showEventDetails</key>' imported.xml | grep -q '<true/>' || fail "showEventDetails was not merged"
        grep -A1 '<key>menuEventTitleLength</key>' imported.xml | grep -q '<integer>60</integer>' || fail "menuEventTitleLength was not merged"
        grep -q '<key>appOwned</key>' imported.xml || fail "the app's own key was dropped"
        grep -q '<key>saved</key>' imported.xml || fail "what the app saved as it quit was lost"
        grep -q 'application id "leits.MeetingBar" to quit' osascript.log || fail "MeetingBar was not asked to quit"
        grep -q '^asuser 501 ' launchctl.log && grep -q -- '--user=alice' sudo.log \
          || fail "MeetingBar was not quit as system.primaryUser"
        [ "$(cat open.log)" = '-g -b leits.MeetingBar' ] || fail "MeetingBar was not relaunched: $(cat open.log)"

        mv imported.plist existing.plist
        rm osascript.log open.log
        ${meetingBarScript} > out 2>&1 || fail "the second activation failed"
        [ ! -e osascript.log ] && [ ! -e open.log ] || fail "MeetingBar was asked about though nothing would change"
        [ ! -e imported.plist ] || fail "an unchanged domain was imported under the running app"
        echo "MeetingBar ok" > $out
      '';
in
{
  inherit
    meetingBarScript
    meetingBarRun
    stubOpen
    stubOsascript
    restartReconciler
    restartFailures
    watched
    fileScenario
    runningDomainScenario
    directoryScenario
    runningRuns
    restartScenario
    restartDirectoryScenario
    restartRuns
    ;

  cases = [
    {
      name = "an entry without whileRunning looks for no process and quits nothing";
      expected = {
        file = [ ];
        domain = [ ];
        directory = [ ];
      };
      actual = lib.mapAttrs (_: drv: drv.whileRunning.skip ++ drv.whileRunning.restart) {
        file = reconcilerOf { };
        domain = reconcilerOf { cfprefsdDomain = "com.example.app"; };
        directory = directoryReconciler {
          inherit lib pkgs;
          entry = {
            package = pkgs.hello;
            source = "/source";
            manageRoot = false;
            noOwner = false;
            xattrs = "all";
            whileRunning = whileRunning { };
          };
          target = "/target";
        };
      };
    }
    {
      # nix-darwin's own pattern for acting as `system.primaryUser`; home-manager
      # runs osascript and open as the activating user, and alone hands the guard
      # `DRY_RUN`.
      name = "a system restart acts as system.primaryUser, a home-manager one as the user";
      expected = {
        system = {
          restart = [ "com.example.First" ];
          asUser = "alice";
          quitTimeout = 10;
          dryRun = false;
        };
        home = {
          restart = [ "com.example.First" ];
          asUser = null;
          quitTimeout = 10;
          dryRun = true;
        };
      };
      actual =
        let
          facts =
            user:
            let
              reconciler = restartReconciler user;
            in
            {
              inherit (reconciler.whileRunning) restart quitTimeout;
              asUser = reconciler.asUser or null;
              dryRun = lib.hasInfix "DRY_RUN" (
                configGraftLib.activationLine {
                  inherit reconciler;
                  baseLink = testBaseLink;
                  honourDryRun = user == null;
                }
              );
            };
        in
        {
          system = facts "alice";
          home = facts null;
        };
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
      # The while-running spec writes out the patterns `lib.escapeRegex` gives for
      # its names; this holds nixpkgs' `escapeRegex` to them.
      name = "lib.escapeRegex still gives the patterns the while-running spec writes out";
      expected = [
        "Long\\.Process-Name\\.App"
        "a\\\\b\\[c\\{d\\(e\\)f\\^g\\$h\\?i\\*j\\+k\\|l\\.m]n}o"
        "Other App"
        "it's"
        "short"
      ];
      actual = map lib.escapeRegex [
        "Long.Process-Name.App"
        "a\\b[c{d(e)f^g$h?i*j+k|l.m]n}o"
        "Other App"
        "it's"
        "short"
      ];
    }
    {
      # What each pattern holds is the while-running spec's to check; this is which
      # pgrep, and the 15-byte cut on Linux alone.
      name = "Darwin runs /usr/bin/pgrep on whole names and Linux procps' pgrep on 15 bytes";
      expected = {
        darwin = {
          pgrep = "pgrep";
          pgrepNameLimit = "";
          skip = [ "App" ];
        };
        linux = {
          pgrep = "procps";
          pgrepNameLimit = "15";
          skip = [ "App" ];
        };
      };
      actual =
        lib.mapAttrs
          (_: drv: {
            pgrepNameLimit = drv.pgrepNameLimit or null;
            inherit (drv.whileRunning) skip;
            # The package on PATH that provides pgrep: Darwin's is a wrapper of that
            # name around /usr/bin/pgrep.
            pgrep = lib.getName (
              lib.findFirst (
                input:
                builtins.elem (lib.getName input) [
                  "pgrep"
                  "procps"
                ]
              ) null drv.runtimeInputs
            );
          })
          {
            darwin = reconcilerOn true { whileRunning.skip = [ "App" ]; };
            linux = reconcilerOn false { whileRunning.skip = [ "App" ]; };
          };
    }
  ];
}
