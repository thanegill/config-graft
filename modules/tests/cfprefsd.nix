# `cfprefsdDomain` entries: how a domain is addressed, and a round trip through
# a stub `defaults` for each way an export can turn out (issue #59).
{ t }:
let
  inherit (t)
    assertionFailures
    configGraftLib
    entry
    failedAssertions
    fileReconcile
    lib
    package
    pkgs
    resolvedBinary
    scenario
    script
    spacedSourceFile
    stubDefaults
    stubPgrep
    systemConfig
    ;

  # The cfprefsd path, run against a stub `defaults` (never the real one) in each
  # of the ways an export can turn out, under both of the shells it runs in:
  # home-manager's `set -euo pipefail`, and the system module's script, which sets
  # none. A failed or empty export must leave the domain alone (issue #59) without
  # aborting what follows; a missing domain, which exports as an empty dictionary,
  # is a first run. An export config-graft cannot read must not be imported either:
  # that stays fatal under home-manager, and the system script skips the domain
  # while its ERR trap counts the failure (see `failingSystemRun`).
  domainEntry = entry {
    package = package;
    settings.a = 1;
    cfprefsdDomain = "com.example.app";
    binary = true;
  };

  domainScript =
    domainEntry:
    fileReconcile {
      inherit lib pkgs;
      format = {
        name = "plist";
      };
      entry = domainEntry;
      desired = configGraftLib.mkDesired {
        inherit lib pkgs;
        format = {
          name = "plist";
        };
        name = "com.example.app.plist";
        entry = domainEntry;
      };
      target = "/unused";
      commands = {
        defaults = stubDefaults;
        pgrep = stubPgrep;
      };
    };

  domainScenario = scenario "cfprefsd-scenario" (domainScript domainEntry);

  domainRuns =
    pkgs.runCommand "config-graft-module-cfprefsd"
      {
        nativeBuildInputs = [ pkgs.libplist ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log
        printf '<plist version="1.0"><dict/></plist>' > empty.xml
        printf '<plist version="1.0"><dict><key>appOwned</key><string>x</string></dict></plist>' > existing.xml
        plistutil -f bin -i empty.xml -o empty.plist
        plistutil -f bin -i existing.xml -o existing.plist

        fail() { echo "$1 (export=$STUB_EXPORT strict=$STRICT)"; cat out; exit 1; }
        for STRICT in 1 0; do
          for STUB_EXPORT in fail nothing missing existing corrupt importfails; do
            export STRICT STUB_EXPORT
            rm -f imported.plist imported.xml log
            status=0
            ${domainScenario} > out 2>&1 || status=$?
            if [ "$STUB_EXPORT:$STRICT" = corrupt:1 ] || [ "$STUB_EXPORT:$STRICT" = importfails:1 ]; then
              [ "$status" != 0 ] || fail "a failed graft or import did not fail the activation"
            else
              [ "$status" = 0 ] || fail "the scenario exited $status"
              grep -q "reached the next entry" out || fail "the script stopped short"
            fi
            case $STUB_EXPORT in
              importfails)
                [ ! -e imported.plist ] || fail "the stub imported after failing"
                ;;
              fail|nothing|corrupt)
                [ ! -e imported.plist ] || fail "imported over the domain after a bad export"
                grep -q "warning: Skipping plist domain com.example.app" out \
                  || fail "skipped without a warning"
                ;;
              missing|existing)
                [ -e imported.plist ] || fail "a good export was not imported"
                plistutil -f xml -i imported.plist -o imported.xml
                grep -q '<key>a</key>' imported.xml || fail "the managed key was not grafted"
                ;;
            esac
            if [ "$STUB_EXPORT" = existing ]; then
              grep -q '<key>appOwned</key>' imported.xml || fail "the domain's own key was dropped"
            fi
          done
        done
        echo "cfprefsd export guard ok" > $out
      '';
in
{
  inherit
    domainEntry
    domainScript
    domainScenario
    domainRuns
    ;

  cases = [
    {
      name = "a relative system cfprefsdDomain path is rejected, and a bare id or absolute path is not";
      expected = 1;
      actual = builtins.length (
        builtins.filter (lib.hasInfix ".cfprefsdDomain is `") (
          failedAssertions (systemConfig {
            managedPlist = {
              "/Library/Preferences/relative.plist" = {
                cfprefsdDomain = "Custom/com.example.relative";
                settings.a = 1;
              };
              "/Library/Preferences/bare.plist" = {
                cfprefsdDomain = "com.example.bare";
                settings.a = 1;
              };
              "/Library/Preferences/absolute.plist" = {
                cfprefsdDomain = "/Library/Preferences/Custom/com.example.absolute";
                settings.a = 1;
              };
            };
          })
        )
      );
    }
    {
      name = "cfprefsdDomain on a non-Darwin host is rejected";
      expected = 1;
      actual = builtins.length (assertionFailures {
        darwin = false;
        entries.probe = {
          cfprefsdDomain = "com.example.app";
        };
      });
    }
    {
      name = "cfprefsdDomain on Darwin is accepted";
      expected = 0;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          cfprefsdDomain = "com.example.app";
        };
      });
    }
    {
      name = "a cfprefsd entry quotes a source path holding a space";
      expected = true;
      actual =
        lib.hasInfix (builtins.unsafeDiscardStringContext "_desired='${spacedSourceFile}'")
          (fileReconcile {
            inherit lib pkgs;
            format.name = "plist";
            entry = entry { cfprefsdDomain = "com.example.app"; };
            desired = spacedSourceFile;
            target = "/target.plist";
          });
    }
    {
      name = "cfprefsd path writes binary even when `binary` is false";
      expected = true;
      actual = lib.hasInfix " --plist-format binary" (script {
        cfprefsdDomain = "com.example.app";
        binary = false;
      });
    }
    {
      # The domain path writes a scratch file it made itself, never `target`.
      name = "cfprefsd path ignores `followSymlinks`";
      expected = false;
      actual = lib.hasInfix "--follow-symlinks" (script {
        cfprefsdDomain = "com.example.app";
        followSymlinks = true;
      });
    }
    {
      # The domain's arrays merge in the scratch file, by the same keys.
      name = "cfprefsd path passes `mergeKeys` too";
      expected = true;
      actual = lib.hasInfix " --plist-format binary --merge-key=name;" (script {
        cfprefsdDomain = "com.example.app";
        mergeKeys = [ "name" ];
      });
    }
    {
      name = "`binary` defaults to true for a cfprefsdDomain entry";
      expected = true;
      actual = resolvedBinary { cfprefsdDomain = "com.example.app"; };
    }
    {
      # Run as root, a bare id would be root's own user domain.
      name = "a system cfprefsdDomain id becomes its /Library/Preferences path";
      expected = [
        "/Library/Preferences/com.example.app"
        "/Library/Preferences/.GlobalPreferences"
        "/Library/Preferences/.GlobalPreferences"
        "/Library/Preferences/.GlobalPreferences"
        "/Library/Preferences/Custom/com.example.app"
        "relative/com.example.app"
      ];
      actual = map configGraftLib.systemDomain [
        "com.example.app"
        "NSGlobalDomain"
        "-g"
        "-globalDomain"
        "/Library/Preferences/Custom/com.example.app"
        "relative/com.example.app"
      ];
    }
    {
      # home-manager runs as the user, whose own domain a bare id already is.
      name = "a home-manager cfprefsdDomain stays a bare id";
      expected = true;
      actual = lib.hasInfix "_domain=com.example.app\n" (script {
        cfprefsdDomain = "com.example.app";
      });
    }
  ];
}
