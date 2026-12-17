# `cfprefsdDomain` entries: how a domain is addressed, and what the snippets hand
# `config-graft-activate-cfprefsd`, whose spec covers each way an export can turn
# out (issue #59); a run through a stub `defaults` checks the wiring.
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
    stubPgrep
    systemConfig
    ;

  # The cfprefsd path, run with the real binary against a stub `defaults` (never
  # the real one) under both of the shells it runs in: home-manager's
  # `set -euo pipefail`, and the system module's script, which sets none. A good
  # export is grafted and imported with the domain's own keys kept; a failed
  # export is a skip that the next entry follows; an export config-graft cannot
  # read is never imported, and fails the activation under home-manager while the
  # system script goes on (its ERR trap counts it; see `failingSystemRun`).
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
      commands.pgrep = stubPgrep;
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
          for STUB_EXPORT in fail existing corrupt; do
            export STRICT STUB_EXPORT
            rm -f imported.plist imported.xml log
            status=0
            ${domainScenario} > out 2>&1 || status=$?
            if [ "$STUB_EXPORT:$STRICT" = corrupt:1 ]; then
              [ "$status" != 0 ] || fail "a failed graft did not fail the activation"
            else
              [ "$status" = 0 ] || fail "the scenario exited $status"
              grep -q "reached the next entry" out || fail "the script stopped short"
            fi
            case $STUB_EXPORT in
              fail|corrupt)
                [ ! -e imported.plist ] || fail "imported over the domain after a bad export"
                grep -q "warning: Skipping plist domain com.example.app" out \
                  || fail "skipped without a warning"
                ;;
              existing)
                [ -e imported.plist ] || fail "a good export was not imported"
                plistutil -f xml -i imported.plist -o imported.xml
                grep -q '<key>a</key>' imported.xml || fail "the managed key was not grafted"
                grep -q '<key>appOwned</key>' imported.xml || fail "the domain's own key was dropped"
                ;;
            esac
          done
        done
        echo "cfprefsd wiring ok" > $out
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
        lib.hasInfix (builtins.unsafeDiscardStringContext "--desired '${spacedSourceFile}'")
          (fileReconcile {
            inherit lib pkgs;
            format.name = "plist";
            entry = entry { cfprefsdDomain = "com.example.app"; };
            desired = spacedSourceFile;
            target = "/target.plist";
          });
    }
    {
      # config-graft-activate-cfprefsd writes binary itself, whatever `binary` says
      # (its spec); the snippet adds no encoding flag of its own.
      name = "cfprefsd path passes no --plist-format of its own, even when `binary` is false";
      expected = false;
      actual = lib.hasInfix "--plist-format" (script {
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
      actual = lib.hasInfix " -- '--merge-key=name'\n" (script {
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
      # The script cannot see home-manager's `run`, so home-manager hands it
      # `DRY_RUN`; the system script never honours it (its `run` would still
      # reconcile).
      name = "a home-manager domain hands DRY_RUN to config-graft-activate-cfprefsd, a system one never";
      expected = {
        home = true;
        system = false;
      };
      actual =
        let
          domainCall =
            honourDryRun:
            fileReconcile {
              inherit lib pkgs honourDryRun;
              format.name = "plist";
              entry = entry { cfprefsdDomain = "com.example.app"; };
              desired = "/desired.plist";
              target = "/unused";
            };
        in
        {
          home = lib.hasInfix "--base \"$_prev\" \${DRY_RUN+--dry-run}\n" (domainCall true);
          system = lib.hasInfix "DRY_RUN" (domainCall false);
        };
    }
    {
      # home-manager runs as the user, whose own domain a bare id already is.
      name = "a home-manager cfprefsdDomain stays a bare id";
      expected = true;
      actual = lib.hasInfix "--domain com.example.app " (script {
        cfprefsdDomain = "com.example.app";
      });
    }
  ];
}
