# Nix-side tests for the module layer, exposed as flake `checks` so `nix flake
# check` runs them. `cargo test` covers the engine; nothing there exercises the
# module's own decisions, so a wrong `binary` default or a re-gated
# `--plist-format binary` would reintroduce issue #33 with the Rust suite fully
# green (the engine's floor never runs on a binary write).
#
# Almost everything here is a pure evaluation of `lib/common.nix`, so the assertions
# read as plain expected/actual. `binaryTargetRun`, `homeFileMigrationRun`,
# `homeBaseRun`, `mergeKeyRun`, `domainRuns`, `runningRuns`, `restartRuns`,
# `failingSystemRun`, `bootBaseRun`, `spacedSourceRun`, `removeRuns`, `unitRun`,
# `createRuns`, `guardRun`, `leftoverRun` and `seedRun` are the exceptions: they
# run the generated script, with the real binary, against files the builder
# makes. `yamlDefaultRun` runs the real binary itself, on the DESIRED the module
# generates, `patternRuns` runs the script against a logging `pgrep` alone, and
# `spacedNameRun` only runs the system builder's commands. A `systemdService` entry
# inside systemd is unit-test.nix's, a VM test. `hmActivation` evaluates the
# home-manager module itself, with home-manager's own pieces stubbed, `homeBaseRun`
# runs its activation, `failingSystemRun` the system module itself, `bootBaseRun`
# the NixOS module, and `realNixosConfig` the NixOS module in a real NixOS
# evaluation.
{
  lib,
  pkgs,
  common,
  package,
}:
let
  configGraftLib = import ./lib;

  # An entry as the submodule would produce it, so `mkEntryReconcileScript` and
  # `mkDesired` see the same shape they see in a real module.
  entry =
    overrides:
    {
      package = pkgs.hello;
      source = null;
      settings = { };
      format = pkgs.formats.plist { };
      cfprefsdDomain = null;
      binary = false;
      followSymlinks = false;
      mergeKeys = [ ];
    }
    // overrides
    // {
      whileRunning = whileRunning (overrides.whileRunning or { });
    };

  # `whileRunning` as the submodule would fill it in.
  whileRunning =
    overrides:
    {
      skip = [ ];
      restart = [ ];
      quitTimeout = 10;
    }
    // overrides;

  # `pkgs` as a Darwin or a Linux host sees it, for the decisions keyed on the
  # platform: `mkAssertions`' cfprefsd guard and which `pgrep` the script runs.
  hostPkgs =
    darwin:
    pkgs
    // {
      stdenv = pkgs.stdenv // {
        hostPlatform = pkgs.stdenv.hostPlatform // {
          isDarwin = darwin;
          system = if darwin then "aarch64-darwin" else "x86_64-linux";
        };
      };
    };

  scriptOn =
    darwin: overrides:
    common.mkEntryReconcileScript {
      inherit lib;
      pkgs = hostPkgs darwin;
      format = {
        name = "plist";
      };
      entry = entry overrides;
      desired = "/desired.plist";
      target = "/target.plist";
    };

  script = scriptOn true;

  # A file entry's script with `whileRunning.restart` set, as `user` would run it
  # (null for home-manager).
  restartScript =
    user:
    common.mkEntryReconcileScript {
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
        common.mkRestartAssertions {
          inherit lib needsUser restartUser;
          pkgs = hostPkgs darwin;
          parent = "environment";
          optionName = "managedPlist";
          entries.probe = entry { whileRunning.restart = [ "com.example.First" ]; };
        }
      )
    );

  plistEntryType =
    parent:
    common.entryType {
      inherit lib pkgs parent;
      defaultPackage = pkgs.hello;
      format = {
        name = "plist";
        generator = "plist";
        fileExtension = "plist";
        settingsExample = { };
      };
      targetOption = lib.mkOption { type = lib.types.str; };
      cfprefsdDescription = "test";
    };

  directoryEntryType =
    parent:
    common.directoryEntryType {
      inherit lib pkgs parent;
      defaultPackage = pkgs.hello;
      targetOption = lib.mkOption { type = lib.types.str; };
      sourceDescription = "test";
      noOwnerDefault = false;
    };

  # The documented default of an entry's `package` option, as the manual renders it.
  packageDefaultText = type: (type.getSubOptions [ ]).package.defaultText.text;

  # An entry's option defaults, `binary`'s computed from `cfprefsdDomain` among
  # them, observed through an evaluated submodule rather than the plain attrset above.
  resolvedEntry =
    parent: overrides:
    let
      evaluated = lib.evalModules {
        modules = [
          {
            options.entries = lib.mkOption {
              type = plistEntryType parent;
              default = { };
            };
          }
          { entries.probe = overrides; }
        ];
      };
    in
    evaluated.config.entries.probe;

  resolvedBinary = overrides: (resolvedEntry "home" overrides).binary;

  # Whether an entry of `type` takes `source` as its value, or its type refuses it.
  sourceAccepted =
    type: source:
    (builtins.tryEval
      (lib.evalModules {
        modules = [
          { options.entries = lib.mkOption { inherit type; }; }
          { entries.probe.source = source; }
        ];
      }).config.entries.probe.source
    ).success;

  # The DESIRED derivation for one entry, as a path so two can be compared without
  # building either.
  desiredDrv =
    overrides:
    (common.mkDesired {
      inherit lib pkgs;
      format = {
        name = "plist";
      };
      name = "com.example.app.plist";
      entry = entry overrides;
    }).drvPath;

  # The entry submodule shape a plain `managedPlist` file entry resolves to, with
  # this flake's own build so the script can actually be run.
  fileEntry = entry {
    package = package;
    settings.a = 1;
  };

  # A case pure evaluation cannot answer: what the module's own decisions do to a
  # *binary* plist on disk. macOS stores Preferences as binary, and an entry at its
  # defaults must leave the app's own XML-illegal bytes intact (issue #43) -- which
  # holds only while the script omits `--plist-format`, the engine follows the
  # target's encoding, and the two agree about what "follow" means. A flag mapping
  # test sees none of that.
  binaryTargetRun =
    pkgs.runCommand "config-graft-module-binary-target"
      {
        nativeBuildInputs = [
          pkgs.libplist
          package
        ];
      }
      ''
        # Raw ESC 0x1B, as macOS writes into `NSUserKeyEquivalents`. Built by printf
        # rather than spelled here so nothing along the way has to carry the byte.
        printf '%s' \
          '<?xml version="1.0" encoding="UTF-8"?>' \
          '<plist version="1.0"><dict><key>NSUserKeyEquivalents</key><dict>' \
          > target.xml
        printf '<key>\033Window</key><string>@~n</string></dict></dict></plist>' >> target.xml
        plistutil -f bin -i target.xml -o target.plist

        run() { "$@"; }
        _i() { :; }
        _prev=""
        ${common.mkEntryReconcileScript {
          inherit lib pkgs;
          format = {
            name = "plist";
          };
          entry = fileEntry;
          desired = common.mkDesired {
            inherit lib pkgs;
            format = {
              name = "plist";
            };
            name = "com.example.app.plist";
            entry = fileEntry;
          };
          target = "target.plist";
        }}

        [ "$(head -c 7 target.plist)" = "bplist0" ] \
          || { echo "target was re-encoded, not followed"; exit 1; }
        plistutil -f xml -i target.plist -o roundtrip.xml
        grep -qa "$(printf '\033')Window" roundtrip.xml \
          || { echo "the app's own ESC byte did not survive"; exit 1; }
        grep -q '<key>a</key>' roundtrip.xml \
          || { echo "the managed key was not grafted in"; exit 1; }
        echo ok > $out
      '';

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

  # A failing export still leaves a well-formed empty plist behind, so the exit
  # status is the only thing that can tell it from a missing domain.
  stubDefaults = pkgs.writeShellScript "stub-defaults" ''
    echo "$*" >> "$STUB_LOG"
    case "$1:$STUB_EXPORT" in
      export:fail)
        cp "$STUB_DIR/empty.plist" "$3"
        echo "stub: export failed" >&2
        exit 1
        ;;
      export:nothing) ;;
      export:missing) cp "$STUB_DIR/empty.plist" "$3" ;;
      read:missing) exit 1 ;;
      export:existing) cp "$STUB_DIR/existing.plist" "$3" ;;
      export:corrupt) echo "not a plist" > "$3" ;;
      export:importfails) cp "$STUB_DIR/existing.plist" "$3" ;;
      import:importfails)
        echo "stub: import failed" >&2
        exit 1
        ;;
      import:*) cp "$3" "$STUB_DIR/imported.plist" ;;
    esac
  '';

  # A generated reconcile script as an activation runs it: with the helpers
  # home-manager provides, under `set -euo pipefail` when `STRICT=1` (home-manager)
  # and without errexit otherwise (the system script), and followed by a marker
  # that only prints if nothing aborted the run.
  scenario =
    name: reconcile:
    pkgs.writeShellScript name ''
      if [[ $STRICT == 1 ]]; then set -euo pipefail; fi
      run() { "$@"; }
      _i() { :; }
      _iWarn() {
        _fmt="$1"
        shift
        printf "warning: $_fmt\n" "$@"
      }
      _prev=""
      ${reconcile}
      echo "reached the next entry"
    '';

  domainScript =
    domainEntry:
    common.mkEntryReconcileScript {
      inherit lib pkgs;
      format = {
        name = "plist";
      };
      entry = domainEntry;
      desired = common.mkDesired {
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

  # The home-manager module's activation entries, evaluated without a home-manager
  # input: `lib.hm.dag.entryAfter` and the few options the module writes are
  # stubbed, which is enough to read each entry's ordering. `home` is the `home`
  # settings, or a whole module when it is a function.
  hmConfig =
    home:
    let
      hmLib = lib.extend (
        _: _: {
          hm.dag.entryAfter = after: data: { inherit after data; };
        }
      );
      stub = type: lib.mkOption { inherit type; };
    in
    (hmLib.evalModules {
      modules = [
        (import ./home-manager.nix {
          self.packages.${pkgs.stdenv.hostPlatform.system}.default = package;
        })
        {
          options.home = {
            file = stub (
              lib.types.attrsOf (
                lib.types.submodule (
                  { name, ... }:
                  {
                    freeformType = lib.types.attrsOf lib.types.raw;
                    options.enable = lib.mkOption {
                      type = lib.types.bool;
                      default = true;
                    };
                    options.target = lib.mkOption {
                      type = lib.types.nonEmptyStr;
                      default = name;
                    };
                  }
                )
              )
            );
            activation = stub (lib.types.attrsOf lib.types.raw);
            homeDirectory = stub lib.types.str;
          };
          options.assertions = stub (lib.types.listOf lib.types.raw);
          config = {
            _module.args.pkgs = pkgs;
            home = {
              homeDirectory = "/home/probe";
            }
            // lib.optionalAttrs (!builtins.isFunction home) home;
          };
        }
      ]
      ++ lib.optional (builtins.isFunction home) home;
    }).config;

  # An evaluated home-manager configuration's BASE tree, as DESIRED by path.
  homeBaseLinks = config: config.home.file.".local/state/config-graft/base".source.entries;

  hmActivation =
    (hmConfig {
      managedJson.probe = {
        settings.a = 1;
        followSymlinks = true;
        mergeKeys = [ "name" ];
      };
      managedDirectory.tree.source = pkgs.emptyDirectory;
    }).home.activation;

  # The messages of the assertions that fail for a configuration.
  failedAssertions = config: map (a: a.message) (builtins.filter (a: !a.assertion) config.assertions);

  # An entry moved from `home.file` to `managedJson`: until home-manager's
  # `linkGeneration` removes it, the target is still the old generation's link into
  # the store. The module's script must refuse that link rather than write through
  # it, and once the link is gone must create a regular file -- which is why the
  # activation is ordered after `linkGeneration` (`hmActivation` above).
  homeFileMigrationRun =
    let
      oldHomeFile = pkgs.writeText "old-home-file.json" ''{"a":0}'';
      reconcile = common.mkEntryReconcileScript {
        inherit lib pkgs;
        format = {
          name = "json";
        };
        entry = entry {
          inherit package;
          format = pkgs.formats.json { };
        };
        desired = pkgs.writeText "desired.json" ''{"a":1}'';
        target = "target.json";
      };
    in
    pkgs.runCommand "config-graft-module-home-file-migration" { } ''
      run() { "$@"; }
      _i() { :; }
      _prev=""
      ln -s ${oldHomeFile} target.json

      if ( ${reconcile} ) 2> refused.log; then
        echo "wrote through the old home.file link"; exit 1
      fi
      grep -q -- '--follow-symlinks' refused.log \
        || { echo "the refusal did not name the flag:"; cat refused.log; exit 1; }
      [ "$(readlink target.json)" = ${oldHomeFile} ] \
        || { echo "the old link was replaced"; exit 1; }

      rm target.json
      ${reconcile}
      [ -f target.json ] && [ ! -L target.json ] \
        || { echo "no regular file after the link was removed"; exit 1; }
      grep -q '"a": 1' target.json \
        || { echo "the managed key was not written"; exit 1; }
      echo ok > $out
    '';

  # Which BASE a home-manager switch reads, through the module's own activation:
  # the previous generation's BASE tree, laid out as home-manager lays out
  # `home-files`, a link per `home.file`, so the tree is the module's own build.
  # It applied `{a, b}` and this one declares `{a}`, so only a BASE read from it
  # prunes `b`; `user`, the app's own key, always stays. The name holds a space,
  # which the BASE path carries escaped.
  homeBaseRun =
    let
      previous = hmConfig {
        managedJson."my app.json".settings = {
          a = 1;
          b = 2;
        };
        managedDirectory.plugins.source = pkgs.emptyDirectory;
      };
      treeOf = config: config.home.file.".local/state/config-graft/base".source;
      activation =
        (hmConfig { managedJson."my app.json".settings.a = 1; }).home.activation.managedJson.data;
    in
    pkgs.runCommand "config-graft-module-home-base" { nativeBuildInputs = [ pkgs.jq ]; } ''
      sed "s|/home/probe|$PWD/home|g" ${pkgs.writeText "home-base-activation" activation} > activation
      [ -d ${treeOf previous}/managed-directory/plugins ] \
        || { echo "the BASE tree has no directory entry"; ls -R ${treeOf previous}; exit 1; }
      tree=old-generation/home-files/.local/state/config-graft/base

      # expect LABEL WANT [PREVIOUS-TREE]
      expect() {
        rm -rf home old-generation
        mkdir -p home "$(dirname "$tree")"
        if [[ -n ''${3-} ]]; then ln -s "$3" "$tree"; fi
        printf '%s' '{"a":1,"b":2,"user":3}' > "home/my app.json"
        (
          set -euo pipefail
          run() { "$@"; }
          _i() { :; }
          verboseEcho() { :; }
          if [[ -n ''${3-} ]]; then oldGenPath=$PWD/old-generation; fi
          source ./activation
        ) || { echo "$1: the activation failed"; exit 1; }
        [ "$(jq -c keys "home/my app.json")" = "$2" ] \
          || { echo "$1: kept $(jq -c keys "home/my app.json"), expected $2"; exit 1; }
      }

      expect "BASE from the previous generation's tree" '["a","user"]' ${treeOf previous}
      expect "an entry the previous generation did not have" '["a","b","user"]' ${treeOf (hmConfig { })}
      expect "a first switch" '["a","b","user"]'
      echo "home-manager BASE ok" > $out
    '';

  # `mergeKeys` through the live reconcile script and the real binary: a record
  # DESIRED and the app both changed is merged into one, which value matching
  # would keep twice. The scope's path holds a space, so it reaches the binary as
  # one word only if the module quotes it, and the field starts with `-`, so it
  # reads as a value only when joined to its flag by `=`.
  mergeKeyRun =
    let
      reconcile = common.mkEntryReconcileScript {
        inherit lib pkgs;
        format = {
          name = "json";
        };
        entry = entry {
          inherit package;
          format = pkgs.formats.json { };
          mergeKeys = [
            "-id"
            "my servers=-id"
          ];
        };
        desired = pkgs.writeText "desired.json" ''{"my servers":[{"-id":"a","port":2}]}'';
        target = "target.json";
      };
    in
    pkgs.runCommand "config-graft-module-merge-keys" { nativeBuildInputs = [ pkgs.jq ]; } ''
      run() { "$@"; }
      _i() { :; }
      printf '%s' '{"my servers":[{"-id":"a","port":1}]}' > base.json
      printf '%s' '{"my servers":[{"-id":"a","port":1,"app":true}]}' > target.json
      _prev=base.json
      ${reconcile}
      jq -e '."my servers" == [{"-id":"a","port":2,"app":true}]' target.json > /dev/null \
        || { echo "the record was not merged by its key:"; cat target.json; exit 1; }
      echo "mergeKeys ok" > $out
    '';

  # `whileRunning.skip` on each kind of entry, against a stub `pgrep` answering
  # `STUB_FIRST` for the first name and `STUB_SECOND` for the second: 0 (a match)
  # or 2 (pgrep failed) for either must skip the entry, leave its target alone and
  # name the process that decided it; 1 (no match) for both must reconcile it.
  stubPgrep = pkgs.writeShellScript "stub-pgrep" ''
    echo "$*" >> "$STUB_DIR/pgrep.log"
    case "$3" in
      MeetingBar) exit "$STUB_FIRST" ;;
      *) exit "$STUB_SECOND" ;;
    esac
  '';

  watched = [
    "MeetingBar"
    "Other App"
  ];

  fileScenario = scenario "running-file-scenario" (
    common.mkEntryReconcileScript {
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
    }
  );

  runningDomainScenario = scenario "running-cfprefsd-scenario" (
    domainScript (domainEntry // { whileRunning = whileRunning { skip = watched; }; })
  );

  directoryScenario = scenario "running-directory-scenario" (
    common.mkDirectoryReconcileScript {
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
    }
  );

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
        common.mkEntryReconcileScript {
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

  restartScenario = scenario "restart-scenario" (
    common.mkEntryReconcileScript {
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
    }
  );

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

  # A system module evaluated with `managed` as its `environment` settings, or as a
  # whole module when it is a function. The few platform options the module sets
  # are declared here as plain sinks.
  systemModuleConfig =
    module: managed:
    (lib.evalModules {
      modules = [
        module
        {
          config._module.args.pkgs = pkgs;
          options = {
            system.activationScripts = lib.mkOption {
              type = lib.types.attrsOf lib.types.raw;
              default = { };
            };
            system.systemBuilderCommands = lib.mkOption {
              type = lib.types.lines;
              default = "";
            };
            assertions = lib.mkOption {
              type = lib.types.listOf lib.types.raw;
              default = [ ];
            };
            environment.etc = lib.mkOption {
              type = lib.types.attrsOf (
                lib.types.submodule (
                  { name, ... }:
                  {
                    freeformType = lib.types.attrsOf lib.types.raw;
                    options.target = lib.mkOption {
                      type = lib.types.str;
                      default = name;
                    };
                  }
                )
              );
              default = { };
            };
            systemd.services = lib.mkOption {
              type = lib.types.attrsOf lib.types.anything;
              default = { };
            };
            systemd.packages = lib.mkOption {
              type = lib.types.listOf lib.types.package;
              default = [ ];
            };
            systemd.package = lib.mkOption {
              type = lib.types.raw;
              default = "/systemd";
            };
            warnings = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
            };
          };
        }
        (if builtins.isFunction managed then managed else { environment = managed; })
      ];
    }).config;

  # The system module's activation script, from a real evaluation of
  # `lib/system.nix`, so what runs is the wiring around the shared reconcile
  # bodies: the shims, the BASE probe and the failure handling.
  systemConfig = systemModuleConfig (
    { config, ... }:
    import ./lib/system.nix {
      inherit config lib pkgs;
      defaultPackage = package;
      activationWiring = script: { config-graft = script; };
    }
  );

  # The NixOS module itself, wired into activation as nixos.nix wires it.
  nixosConfig = systemModuleConfig (
    import ./nixos.nix {
      self.packages.${pkgs.stdenv.hostPlatform.system}.default = package;
    }
  );

  # Which BASE a NixOS activation reads, with every root it can come from faked in
  # the build directory: /etc/static (as the capture snippet records it before
  # `etc`), /run/current-system and the system profile. Generation `last` was the
  # last activated and wrote `plugins = [a b]`; generation `next`, the one being
  # activated, declares `[a c]`. Only BASE = last turns [a b] into [a c]: BASE =
  # next keeps b and reads the missing c as the user's deletion ([a b]), and no
  # BASE keeps b and adds c ([a b c]).
  bootGeneration = plugins: nixosConfig { managedJson."/etc/app.json".settings.plugins = plugins; };

  bootLast = bootGeneration [
    "a"
    "b"
  ];

  bootNext = bootGeneration [
    "a"
    "c"
  ];

  bootBaseRun =
    let
      scripts = bootNext.system.activationScripts;
      inherit (scripts.config-graft) text;
      script = builtins.head (lib.splitString " " text);
      generation = config: name: ''
        (
          out=$PWD/${name}
          mkdir -p "$out"
          ${config.system.systemBuilderCommands}
        )
        mkdir ${name}-etc
        ln -s ${config.environment.etc.config-graft.source} ${name}-etc/config-graft
      '';
    in
    pkgs.runCommand "config-graft-module-boot-base" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${generation bootLast "last"}
      ${generation bootNext "next"}
      mkdir pre-upgrade-etc
      mkdir -p no-entry-etc/config-graft
      sed -e "s|/run/current-system|$PWD/current-system|g" \
        -e "s|/nix/var/nix/profiles/system|$PWD/profile|g" \
        -e "s|/etc/app.json|$PWD/app.json|g" ${script} > reconcile
      chmod +x reconcile
      {
        printf '%s\n' ${lib.escapeShellArg scripts.config-graft-etc-static.text} \
          | sed "s|/etc/static|$PWD/etc-static|g"
        printf '%s\n' ${lib.escapeShellArg (lib.replaceStrings [ script ] [ "./reconcile" ] text)}
      } > activate
      export systemConfig=$PWD/next

      # expect LABEL WANT ETC-STATIC CURRENT-SYSTEM PROFILE [COMMAND]
      expect() {
        rm -f etc-static current-system profile
        if [ -n "$3" ]; then ln -s "$PWD/$3" etc-static; fi
        if [ -n "$4" ]; then ln -s "$PWD/$4" current-system; fi
        if [ -n "$5" ]; then ln -s "$PWD/$5" profile; fi
        echo '{"plugins": ["a", "b"], "app": 1}' > app.json
        ''${6:-bash ./activate} > out 2>&1 || { echo "$1: the activation failed"; cat out; exit 1; }
        [ "$(jq -c .plugins app.json)" = "$2" ] \
          || { echo "$1: plugins are $(jq -c .plugins app.json), expected $2"; exit 1; }
      }

      expect "a boot after nixos-rebuild boot" '["a","c"]' last-etc "" next
      expect "a switch" '["a","c"]' last-etc last next
      expect "the first switch after upgrading" '["a","c"]' pre-upgrade-etc last next
      expect "a switch on an overlay /etc" '["a","c"]' "" last next
      expect "a bootloader rollback on an overlay /etc" '["a","c"]' "" "" last
      expect "a new entry, under a root without its BASE" '["a","b","c"]' no-entry-etc last next
      expect "the first boot after upgrading" '["a","b"]' pre-upgrade-etc "" next
      expect "an activation with nothing to read" '["a","b"]' "" "" ""
      expect "nix-darwin's call, with no arguments" '["a","b","c"]' "" "" next ./reconcile
      echo "boot BASE ok" > $out
    '';

  # The NixOS module inside a real NixOS evaluation with `module`. Only evaluated,
  # never built.
  realNixosConfig =
    module:
    (import "${pkgs.path}/nixos/lib/eval-config.nix" {
      system = "x86_64-linux";
      modules = [
        (import ./nixos.nix { self.packages.x86_64-linux.default = package; })
        {
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "/dev/null";
            fsType = "ext4";
          };
          system.stateVersion = "25.11";
        }
        module
      ];
    }).config;

  # The activate script with a classic and an overlay /etc: it records
  # /etc/static before `etc` repoints it, and reconciles after.
  nixosActivateScript =
    overlay:
    (realNixosConfig {
      environment.managedJson."/etc/app.json".settings.a = 1;
      system.etc.overlay.enable = lib.mkIf overlay true;
      boot.initrd.systemd.enable = lib.mkIf overlay true;
      systemd.sysusers.enable = lib.mkIf overlay true;
    }).system.activationScripts.script;

  # The script before and after the headline activation-script.nix gives `etc`.
  splitAtEtc =
    script:
    let
      parts = lib.splitString "#### Activation script snippet etc:" (
        builtins.unsafeDiscardStringContext script
      );
    in
    {
      count = builtins.length parts;
      before = builtins.head parts;
      after = lib.last parts;
    };

  systemActivation = managed: (systemConfig managed).system.activationScripts.config-graft;

  # A failing entry fails the system activation without stopping the entries after
  # it: NixOS reports the snippet and fails the switch, nix-darwin aborts at the
  # end. The script is the module's own, copied with `/usr/bin/defaults` and
  # `pgrep` pointed at the stubs. `bad.json` sorts first and holds no JSON, so
  # config-graft refuses it; a cfprefsd graft that fails counts as a failure, while
  # a skip and a pgrep probe that finds nothing do not.
  systemScenario = systemActivation {
    managedJson = {
      "bad.json".settings.a = 1;
      "good.json".settings.a = 1;
    };
    managedPlist."com.example.app.plist" = {
      cfprefsdDomain = "com.example.app";
      settings.a = 1;
      whileRunning.skip = [ "MeetingBar" ];
    };
  };

  failingSystemRun =
    pkgs.runCommand "config-graft-module-system-failure"
      {
        nativeBuildInputs = [ pkgs.libplist ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log STUB_FIRST=1
        printf '<plist version="1.0"><dict/></plist>' > empty.xml
        plistutil -f bin -i empty.xml -o empty.plist
        printf '<plist version="1.0"><dict><key>appOwned</key><string>x</string></dict></plist>' > existing.xml
        plistutil -f bin -i existing.xml -o existing.plist
        sed -e 's|/usr/bin/defaults|${stubDefaults}|g' \
          -e 's|[^ ]*/bin/pgrep |${stubPgrep} |g' ${systemScenario} > activate
        chmod +x activate
        grep -q '${stubPgrep} -x' activate || { echo "pgrep was not stubbed"; exit 1; }

        fail() { echo "$1"; cat out; exit 1; }
        expect() {
          echo '{"app": true}' > good.json
          rm -f imported.plist
          status=0
          ./activate > out 2>&1 || status=$?
          [ "$status" = "$1" ] || fail "$2: exited $status, expected $1"
          grep -q '"a"' good.json || fail "$2: good.json was not reconciled"
        }

        echo 'not json' > bad.json
        STUB_EXPORT=existing expect 1 "a refused file entry"
        [ "$(cat bad.json)" = 'not json' ] || fail "the refused target was touched"
        [ -e imported.plist ] || fail "the domain after the failure was not reconciled"
        grep -q "a managed entry failed" out || fail "the failure went unreported"

        echo '{"app": true}' > bad.json
        rm -f log
        STUB_EXPORT=existing expect 0 "a clean run"
        [ -e imported.plist ] || fail "a clean run did not reconcile the domain"
        for verb in export import; do
          grep -q "^$verb /Library/Preferences/com.example.app " log \
            || fail "$verb did not address the system-wide domain by path"
        done
        STUB_EXPORT=corrupt expect 1 "a failed cfprefsd graft"
        [ ! -e imported.plist ] || fail "a failed cfprefsd graft was imported"
        STUB_EXPORT=importfails expect 1 "a failed cfprefsd import"
        [ ! -e imported.plist ] || fail "the stub imported after failing"
        STUB_EXPORT=fail expect 0 "a skipped export"
        [ ! -e imported.plist ] || fail "a skipped export was imported"
        STUB_FIRST=0 STUB_EXPORT=existing expect 0 "a skip while running"
        [ ! -e imported.plist ] || fail "a running app's domain was reconciled"
        echo "system failure handling ok" > $out
      '';

  # An entry whose name holds characters a store path cannot (a space here): its
  # DESIRED must still build, even from a `format` whose generator calls
  # `builtins.toFile`, which refuses such a name where stdenv would sanitize it,
  # and both platforms must quote its BASE path as the activation reads it.
  spacedSystem = systemConfig {
    managedJson."/Library/Application Support/x.json".settings.a = 1;
    managedJson."/etc/a/b.json".settings.a = 1;
    managedJson."/etc/a-b.json".settings.a = 2;
  };

  spacedHome = hmConfig {
    managedJson."Library/Application Support/x.json" = {
      settings.a = 1;
      format = {
        inherit (pkgs.formats.json { }) type;
        generate = name: value: builtins.toFile name (builtins.toJSON value);
      };
    };
  };

  spacedNameRun =
    pkgs.runCommand "config-graft-module-spaced-name" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        (
          out=$PWD/toplevel
          mkdir -p "$out"
          ${spacedSystem.system.systemBuilderCommands}
        )
        link='toplevel/config-graft/managed-json/Library-Application\x20Support-x.json'
        [ "$(jq -c . "$link")" = '{"a":1}' ] || { echo "the system BASE was not linked at $link"; ls -R toplevel; exit 1; }
        [ "$(jq -c . toplevel/config-graft/managed-json/etc-a-b.json)" = '{"a":1}' ] \
          && [ "$(jq -c . 'toplevel/config-graft/managed-json/etc-a\x2db.json')" = '{"a":2}' ] \
          || { echo "a/b.json and a-b.json do not have their own BASE"; ls -R toplevel; exit 1; }
        grep -qF "_prev=\"\$_prevRoot\"/'config-graft/managed-json/Library-Application\x20Support-x.json'" \
          ${spacedSystem.system.activationScripts.config-graft} \
          || { echo "the activation reads BASE from another path"; exit 1; }
        [ "$(jq -c . ${
          (homeBaseLinks spacedHome)."managed-json/Library-Application\\x20Support-x.json"
        })" = '{"a":1}' ] || { echo "the home-manager DESIRED is wrong"; exit 1; }
        grep -qF "\"\$oldGenPath/home-files\"/'.local/state/config-graft/base/managed-json/Library-Application\x20Support-x.json'" \
          ${pkgs.writeText "spaced-home-activation" spacedHome.home.activation.managedJson.data} \
          || { echo "home-manager reads BASE from another path"; exit 1; }
        echo "spaced entry name ok" > $out
      '';

  # A `source` inside the store whose path holds a space: every place the generated
  # shell names it must quote it, or the path splits into two words.
  spacedSource = pkgs.writeTextDir "my config/app.json" ''{"a": 1}'';
  spacedSourceFile = "${spacedSource}/my config/app.json";
  spacedSourceTree = "${spacedSource}/my config";

  spacedSourceSystem = systemConfig {
    managedJson."/etc/app.json".source = spacedSourceFile;
    managedDirectory."/srv/tree".source = spacedSourceTree;
  };

  spacedSourceRun =
    pkgs.runCommand "config-graft-module-spaced-source" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        run() { "$@"; }
        _i() { :; }
        _prev=""
        ${common.mkEntryReconcileScript {
          inherit lib pkgs;
          format.name = "json";
          entry = entry {
            inherit package;
            source = spacedSourceFile;
          };
          desired = spacedSourceFile;
          target = "file.json";
        }}
        [ "$(jq -c . file.json)" = '{"a":1}' ] || { echo "the file entry was not reconciled"; exit 1; }
        ${common.mkDirectoryReconcileScript {
          inherit lib pkgs;
          entry = {
            inherit package;
            source = spacedSourceTree;
            manageRoot = false;
            noOwner = true;
            xattrs = "none";
            whileRunning = whileRunning { };
          };
          target = "tree";
        }}
        [ "$(jq -c . tree/app.json)" = '{"a":1}' ] || { echo "the directory entry was not reconciled"; exit 1; }
        (
          out=$PWD/toplevel
          mkdir -p "$out"
          ${spacedSourceSystem.system.systemBuilderCommands}
        )
        [ "$(jq -c . toplevel/config-graft/managed-json/etc-app.json)" = '{"a":1}' ] \
          && [ "$(jq -c . toplevel/config-graft/managed-directory/srv-tree/app.json)" = '{"a":1}' ] \
          || { echo "the system BASE paths were not linked"; ls -lR toplevel; exit 1; }
        echo "spaced source ok" > $out
      '';

  # A YAML entry at its default `format`: strings that are numbers in YAML 1.2,
  # which config-graft reads, must reach the target as strings, as values and as
  # keys. The first apply writes them, the next run finds nothing to change, and
  # what was written matches a target holding them quoted by hand.
  yamlDefaultDesired =
    (homeBaseLinks (hmConfig {
      managedYaml."app.yaml".settings = {
        a = "1e3";
        b = "0o17";
        c = "-.5";
        d = "+.inf";
        "1e3" = "key";
        "0o17" = "octal";
        "+.inf" = "infinity";
      };
    }))."managed-yaml/app.yaml";

  yamlDefaultRun = pkgs.runCommand "config-graft-module-yaml-default" { } ''
    graft() { ${lib.getExe package} yaml "$@"; }
    fail() { echo "$1"; cat ${yamlDefaultDesired}; exit 1; }
    graft target.yaml ${yamlDefaultDesired} "" || fail "the first apply failed on:"
    graft --check --diff target.yaml ${yamlDefaultDesired} ${yamlDefaultDesired} \
      || fail "the next run would change what the first wrote, from:"
    printf 'a: "1e3"\nb: "0o17"\nc: "-.5"\nd: "+.inf"\n"1e3": key\n"0o17": octal\n"+.inf": infinity\n' > expected.yaml
    graft --check --diff expected.yaml target.yaml "" || fail "numbers were written, from:"
    echo "YAML 1.2 default ok" > $out
  '';

  # An entry with `settings = null` (or a directory entry with `source = null`),
  # through the live reconcile script, against files the builder makes. BASE is
  # `PREV`, the previous generation's BASE; each case runs under both shells,
  # then again with BASE set to the empty DESIRED this generation records, as the
  # next generation would, which must change nothing.
  formatsByName = builtins.listToAttrs (
    map (format: lib.nameValuePair format.name format) configGraftLib.formats
  );

  removal =
    name: formatName: overrides:
    let
      removingEntry = entry (
        {
          inherit package;
          settings = null;
        }
        // overrides
      );
      format = formatsByName.${formatName};
      desired = common.mkDesired {
        inherit lib pkgs format;
        name = "removal-${name}";
        entry = removingEntry;
      };
    in
    {
      inherit desired;
      script = pkgs.writeShellScript "removal-${name}" ''
        if [[ $STRICT == 1 ]]; then set -euo pipefail; fi
        run() { "$@"; }
        _i() { :; }
        _iWarn() { :; }
        _prev=''${PREV-}
        ${common.mkEntryReconcileScript {
          inherit
            lib
            pkgs
            format
            desired
            ;
          entry = removingEntry;
          target = "${name}.${format.fileExtension}";
          commands.defaults = stubDefaults;
        }}
        echo "reached the next entry"
      '';
    };

  directoryRemoval = {
    desired = common.directoryDesired {
      inherit pkgs;
      entry.source = null;
    };
    script = pkgs.writeShellScript "removal-tree" ''
      if [[ $STRICT == 1 ]]; then set -euo pipefail; fi
      run() { "$@"; }
      _i() { :; }
      _prev=''${PREV-}
      ${common.mkDirectoryReconcileScript {
        inherit lib pkgs;
        entry = {
          inherit package;
          source = null;
          manageRoot = true;
          noOwner = true;
          xattrs = "none";
          whileRunning = whileRunning { };
        };
        target = "tree";
      }}
      echo "reached the next entry"
    '';
  };

  removals = {
    json = removal "removed" "json" { };
    missing = removal "missing" "json" { };
    empty = removal "empty" "json" { };
    yaml = removal "removed" "yaml" { };
    toml = removal "removed" "toml" { };
    plist = removal "removed" "plist" { };
    binary = removal "binary" "plist" { binary = true; };
    linked = removal "linked" "json" { };
    followed = removal "followed" "json" { followSymlinks = true; };
    domain = removal "domain" "plist" { cfprefsdDomain = "com.example.app"; };
    tree = directoryRemoval;
  };

  removeRuns =
    pkgs.runCommand "config-graft-module-settings-null"
      {
        nativeBuildInputs = [
          pkgs.libplist
          pkgs.jq
        ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log
        plist() { printf '<plist version="1.0"><dict>%s</dict></plist>' "$2" > "$1.xml"; plistutil -f bin -i "$1.xml" -o "$1"; }
        plist empty.plist ""
        plist existing.plist '<key>managed</key><integer>1</integer><key>appOwned</key><string>x</string>'
        fail() { echo "$1 (strict=$STRICT)"; cat out; exit 1; }
        json() { jq -cS . "$1"; }
        # Run one case: its script, BASE, and the status it must exit with.
        apply() {
          status=0
          PREV=$2 "$1" > out 2>&1 || status=$?
          [ "$status" = "$3" ] || fail "$1 exited $status, expected $3"
        }

        for STRICT in 1 0; do
          export STRICT
          rm -rf work && mkdir work && cd work
          mkdir -p prev dotfiles tree/sub
          echo '{"managed":1,"edited":5}' > prev/removed.json
          echo '{"managed":1,"edited":9,"app":2}' > removed.json
          printf 'managed: 1\n' > prev/removed.yaml
          printf 'managed: 1\n' > removed.yaml
          printf 'managed = 1\n' > prev/removed.toml
          printf 'managed = 1\n# app\napp = 2\n' > removed.toml
          plist prev/removed.plist '<key>managed</key><integer>1</integer>'
          plist removed.plist '<key>managed</key><integer>1</integer><key>app</key><integer>2</integer>'
          printf '<plist version="1.0"><dict><key>managed</key><integer>1</integer><key>app</key><integer>2</integer></dict></plist>' > binary.plist
          echo '{"managed":1}' > prev/linked.json
          echo '{"managed":1,"app":6}' > dotfiles/linked.json
          ln -s dotfiles/linked.json linked.json
          echo '{"managed":1,"app":5}' > dotfiles/followed.json
          ln -s dotfiles/followed.json followed.json
          mkdir -p prev/tree/sub
          echo v1 > prev/tree/managed.txt
          echo v2 > prev/tree/sub/nested.txt
          cp -r prev/tree/. tree/
          echo app > tree/app.txt
          chmod 700 tree

          apply ${removals.json.script} "" 0
          [ "$(json removed.json)" = '{"app":2,"edited":9,"managed":1}' ] \
            || fail "a first generation with no BASE removed something"

          apply ${removals.json.script} prev/removed.json 0
          grep -q "reached the next entry" out || fail "the json removal stopped short"
          [ "$(json removed.json)" = '{"app":2,"edited":9}' ] || fail "json: not reduced to the app's keys: $(cat removed.json)"
          apply ${removals.missing.script} prev/removed.json 0
          [ ! -e missing.json ] || fail "a missing target was created"
          : > empty.json
          apply ${removals.empty.script} prev/removed.json 0
          [ ! -s empty.json ] || fail "an empty target was written"
          apply ${removals.yaml.script} prev/removed.yaml 0
          [ "$(cat removed.yaml)" = '{}' ] || fail "yaml: an all-managed file did not become {}"
          apply ${removals.toml.script} prev/removed.toml 0
          [ "$(cat removed.toml)" = "$(printf '# app\napp = 2')" ] || fail "toml: not pruned"
          apply ${removals.plist.script} prev/removed.plist 0
          apply ${removals.binary.script} prev/removed.plist 0
          for f in removed binary; do
            [ "$(head -c 7 $f.plist)" = bplist0 ] || fail "$f.plist did not stay binary"
            plistutil -f xml -i $f.plist -o $f.xml
            ! grep -q '<key>managed</key>' $f.xml && grep -q '<key>app</key>' $f.xml || fail "$f.plist was not pruned"
          done

          if [ "$STRICT" = 1 ]; then
            apply ${removals.linked.script} prev/linked.json 1
          else
            apply ${removals.linked.script} prev/linked.json 0
          fi
          grep -q -- --follow-symlinks out || fail "a symlinked target was not refused"
          [ -L linked.json ] && [ "$(json dotfiles/linked.json)" = '{"app":6,"managed":1}' ] \
            || fail "a symlinked target was written without followSymlinks"
          apply ${removals.followed.script} prev/linked.json 0
          [ -L followed.json ] && [ "$(json dotfiles/followed.json)" = '{"app":5}' ] \
            || fail "followSymlinks did not prune through the link"

          for STUB_EXPORT in existing missing; do
            export STUB_EXPORT
            rm -f "$STUB_DIR/imported.plist" "$STUB_LOG"
            apply ${removals.domain.script} prev/removed.plist 0
            if [ "$STUB_EXPORT" = existing ]; then
              plistutil -f xml -i "$STUB_DIR/imported.plist" -o imported.xml || fail "the domain was not imported"
              ! grep -q '<key>managed</key>' imported.xml && grep -q '<key>appOwned</key>' imported.xml \
                || fail "the domain was not reduced to its own keys"
            else
              grep -q "^read com.example.app" "$STUB_LOG" || fail "a missing domain was not asked about"
              ! grep -q "^export\|^import" "$STUB_LOG" || fail "a domain that does not exist was exported or created"
            fi
          done

          apply ${removals.tree.script} prev/tree 0
          [ ! -e tree/managed.txt ] && [ ! -e tree/sub ] || fail "the tree's managed files were not pruned"
          [ "$(cat tree/app.txt)" = app ] || fail "the tree's app file was not kept"
          [ "$(stat -c %a tree 2>/dev/null || stat -f %Lp tree)" = 700 ] || fail "the tree root took the empty tree's mode"
          rm -rf tree
          apply ${removals.tree.script} prev/tree 0
          [ ! -e tree ] || fail "a missing tree was created"
          echo 'a file now' > tree
          apply ${removals.tree.script} prev/tree 0
          [ "$(cat tree)" = 'a file now' ] || fail "a file where the tree was is not left alone"
          rm tree && mkdir tree && echo app > tree/app.txt

          checksums() { find . -path ./prev -prune -o \( -type f -o -type l \) ! -name out ! -name '*.sums' -print | sort | xargs sha256sum > "$1"; }
          checksums before.sums
          apply ${removals.json.script} ${removals.json.desired} 0
          apply ${removals.yaml.script} ${removals.yaml.desired} 0
          apply ${removals.toml.script} ${removals.toml.desired} 0
          apply ${removals.plist.script} ${removals.plist.desired} 0
          apply ${removals.binary.script} ${removals.binary.desired} 0
          apply ${removals.followed.script} ${removals.followed.desired} 0
          apply ${removals.tree.script} ${removals.tree.desired} 0
          checksums after.sums
          diff before.sums after.sums || fail "the next generation changed something"
          cd ..
        done
        echo "settings = null ok" > $out
      '';

  # A NixOS configuration holding the service `app` and the given entries.
  unitConfig =
    managedJson:
    nixosConfig (_: {
      systemd.services.app.serviceConfig.ExecStart = "/bin/app";
      environment = { inherit managedJson; };
    });

  unitEntry = {
    systemdService = "app";
    settings.theme = "dark";
  };

  # What the drop-in the module gives `unit` holds: how many `ExecStartPre`
  # lines, the `LoadCredential` values and the store paths it triggers on, and
  # whether systemd reads it after NixOS's `overrides.conf`.
  dropinOf =
    config: unit:
    let
      dropin = lib.findFirst (
        package: package.name == "config-graft-${unit}-dropin"
      ) (throw "no config-graft drop-in for ${unit}") config.systemd.packages;
      values =
        key:
        map (lib.removePrefix "${key}=") (
          builtins.filter (lib.hasPrefix "${key}=") (lib.splitString "\n" dropin.text)
        );
      triggerPaths = builtins.filter (trigger: trigger != "") (
        lib.concatMap (lib.splitString " ") (values "X-ConfigGraft-Triggers")
      );
    in
    {
      sortsAfterOverrides = builtins.lessThan "overrides.conf" (baseNameOf dropin.destination);
      preStarts = builtins.length (values "ExecStartPre");
      preStart = lib.last (values "ExecStartPre");
      credentials = values "LoadCredential";
      seedFallbacks = values "SetCredential";
      inherit triggerPaths;
      triggers = builtins.length triggerPaths;
    };

  # A plist entry tied to `app` whose `unprunedSettings` hold an ESC, with
  # `entryOptions` on top.
  unprunedPlistConfig =
    entryOptions:
    nixosConfig (_: {
      systemd.services.app.serviceConfig.ExecStart = "/bin/app";
      environment.managedPlist."/etc/app.plist" = {
        systemdService = "app";
        settings.a = 1;
        unprunedSettings = escSettings;
      }
      // entryOptions;
    });

  # A binary plist entry's `unprunedSettings` become a binary plist, as its
  # `settings` do, rather than an XML file holding bytes XML forbids.
  unprunedBinaryRun =
    let
      unpruned =
        lib.findFirst (lib.hasSuffix "-unpruned") (throw "no unpruned DESIRED")
          (dropinOf (unprunedPlistConfig { binary = true; }) "app").triggerPaths;
    in
    pkgs.runCommand "config-graft-module-unpruned-binary" { nativeBuildInputs = [ pkgs.libplist ]; } ''
      [ "$(head -c 7 ${unpruned})" = "bplist0" ] \
        || { echo "the unpruned DESIRED is not a binary plist:"; head -c 200 ${unpruned}; exit 1; }
      plistutil -f xml -i ${unpruned} -o unpruned.xml
      grep -qa "$(printf '\033')Window" unpruned.xml \
        || { echo "the ESC did not survive"; cat unpruned.xml; exit 1; }
      echo "binary unpruned ok" > $out
    '';

  startPathEntry = unitEntry // {
    mode = "startPath";
  };

  # A unit entry's `ExecStartPre` script, run with the real binary and a
  # credentials directory the builder makes, with the app stopped as the unit
  # would have it. The target and BASE are relative, so they land in the build
  # directory. Covers what the VM test (unit-test.nix) cannot isolate as cheaply:
  # BASE untouched by a failed merge, and an empty target left alone.
  unitScript =
    createIfMissing:
    common.mkUnitReconcileScript {
      inherit lib pkgs;
      format = {
        name = "json";
      };
      name = "app.json";
      credential = "desired";
      unpruned = pkgs.writeText "unpruned.json" ''{"providers": {"p1": {"domain": "demo"}}}'';
      entry = entry {
        inherit package createIfMissing;
        settings.theme = "dark";
        target = "app.json";
        basePath = ".app.json.config-graft-base";
      };
    };

  # A unit entry with `mergeKeys` and an identity field of the same record in
  # `unprunedSettings`: both grafts must match the record by its key.
  mergeKeyUnitEntry = startPathEntry // {
    mergeKeys = [ "my servers=-id" ];
    settings."my servers" = [
      {
        "-id" = "a";
        port = 2;
      }
    ];
    unprunedSettings."my servers" = [
      {
        "-id" = "a";
        domain = "demo";
      }
    ];
  };

  mergeKeyUnitScript = common.mkUnitReconcileScript {
    inherit lib pkgs;
    format = {
      name = "json";
    };
    name = "servers.json";
    credential = "servers";
    unpruned = pkgs.writeText "unpruned.json" (builtins.toJSON mergeKeyUnitEntry.unprunedSettings);
    entry = entry {
      inherit package;
      inherit (mergeKeyUnitEntry) mergeKeys;
      createIfMissing = false;
      target = "servers.json";
      basePath = ".servers.json.config-graft-base";
    };
  };

  # A start-path entry with `settings = null`, removing what it last applied.
  unitRemovingScript = common.mkUnitReconcileScript {
    inherit lib pkgs;
    format = {
      name = "json";
    };
    name = "gone.json";
    credential = "gone";
    unpruned = null;
    entry = entry {
      inherit package;
      settings = null;
      createIfMissing = false;
      target = "gone.json";
      basePath = ".gone.json.config-graft-base";
    };
  };

  # The `ExecStartPre` the module's drop-in gives a unit, with an active
  # start-path entry and one emptied (inactive) while its BASE is still on disk.
  # Targets are relative, so they land in the build directory.
  unitStartConfig = nixosConfig (_: {
    systemd.services.app.serviceConfig.ExecStart = "/bin/app";
    environment.managedJson = {
      "on.json" = startPathEntry;
      "off.json" = {
        systemdService = "app";
        mode = "startPath";
      };
    };
  });

  unitStartDropin = dropinOf unitStartConfig "app";

  unitRun = pkgs.runCommand "config-graft-module-unit" { nativeBuildInputs = [ pkgs.jq ]; } ''
    fail() { echo "$1"; cat out; exit 1; }
    json() { jq -cS . "$1"; }
    mkdir creds
    export CREDENTIALS_DIRECTORY=$PWD/creds
    echo '{"theme": "dark", "providers": {"p1": {"token": "t"}}}' > creds/desired

    ${unitScript false} > out 2>&1 || fail "a missing target failed the start"
    [ ! -e app.json ] && [ ! -e .app.json.config-graft-base ] || fail "a missing target was created"
    grep -q "app.json does not exist yet" out || fail "a missing target was skipped silently"
    : > app.json
    ${unitScript false} > out 2>&1 || fail "an empty target failed the start"
    [ ! -s app.json ] && [ ! -e .app.json.config-graft-base ] || fail "an empty target was written"

    echo '{"theme": "light", "app": 1}' > app.json
    chmod 640 app.json
    ${unitScript false} > out 2>&1 || fail "the merge failed"
    [ "$(json app.json)" = '{"app":1,"providers":{"p1":{"domain":"demo","token":"t"}},"theme":"dark"}' ] \
      || fail "not merged: $(cat app.json)"
    [ "$(json .app.json.config-graft-base)" = '{"providers":{"p1":{"token":"t"}},"theme":"dark"}' ] \
      || fail "BASE is not DESIRED alone: $(cat .app.json.config-graft-base)"
    [ "$(stat -c %a app.json)" = 640 ] || fail "the target lost its mode"
    [ "$(stat -c %a .app.json.config-graft-base)" = 600 ] || fail "BASE is not private"

    echo '{"theme": "dark"}' > creds/desired
    ${unitScript false} > out 2>&1 || fail "the second merge failed"
    [ "$(json app.json)" = '{"app":1,"providers":{"p1":{"domain":"demo"}},"theme":"dark"}' ] \
      || fail "a dropped key was not pruned, or an unpruned one was: $(cat app.json)"

    cp .app.json.config-graft-base base.before
    echo '{"theme": "light"}' > creds/desired
    echo 'not json' > app.json
    ! ${unitScript false} > out 2>&1 || fail "a refused merge did not fail the start"
    cmp -s base.before .app.json.config-graft-base || fail "a failed merge replaced BASE"

    echo '{"app": 1}' > app.json
    rm .app.json.config-graft-base
    mkdir .app.json.config-graft-base
    ! ${unitScript false} > out 2>&1 || fail "a basePath that is a directory did not fail the start"
    [ -z "$(find . -maxdepth 1 -name '.app.json.config-graft-base.*')" ] \
      || fail "a failed BASE write left its temporary copy behind"
    rmdir .app.json.config-graft-base

    rm app.json
    echo '{"theme": "dark"}' > creds/desired
    ${unitScript true} > out 2>&1 || fail "createIfMissing: a missing target failed the start"
    [ "$(json app.json)" = '{"providers":{"p1":{"domain":"demo"}},"theme":"dark"}' ] \
      || fail "createIfMissing: a missing target was not created from DESIRED: $(cat app.json)"
    [ "$(stat -c %a app.json)" = 600 ] || fail "createIfMissing: the new target is not private"
    [ "$(json .app.json.config-graft-base)" = '{"theme":"dark"}' ] \
      || fail "createIfMissing: BASE was not written: $(cat .app.json.config-graft-base)"
    : > app.json
    ${unitScript true} > out 2>&1 || fail "createIfMissing: an empty target failed the start"
    [ "$(json app.json)" = '{"providers":{"p1":{"domain":"demo"}},"theme":"dark"}' ] \
      || fail "createIfMissing: an empty target was not merged: $(cat app.json)"

    echo '{}' > creds/gone
    ${unitRemovingScript} > out 2>&1 || fail "settings = null: a missing target failed the start"
    [ ! -e gone.json ] || fail "settings = null: a missing target was created"
    echo '{"theme": "dark", "app": 1}' > gone.json
    echo '{"theme": "dark"}' > .gone.json.config-graft-base
    ${unitRemovingScript} > out 2>&1 || fail "settings = null: the removal failed"
    [ "$(json gone.json)" = '{"app":1}' ] || fail "settings = null: not reduced to the app's keys: $(cat gone.json)"
    [ "$(json .gone.json.config-graft-base)" = '{}' ] \
      || fail "settings = null: BASE is not the empty document: $(cat .gone.json.config-graft-base)"

    echo '{"my servers": [{"-id": "a", "port": 2}]}' > creds/servers
    echo '{"my servers": [{"-id": "a", "port": 1}]}' > .servers.json.config-graft-base
    echo '{"my servers": [{"-id": "a", "port": 1, "app": true}]}' > servers.json
    ${mergeKeyUnitScript} > out 2>&1 || fail "mergeKeys: the merge failed"
    [ "$(json servers.json)" = '{"my servers":[{"-id":"a","app":true,"domain":"demo","port":2}]}' ] \
      || fail "mergeKeys: the record was not merged by its key in both grafts: $(cat servers.json)"

    rm .app.json.config-graft-base
    echo '{"theme": "dark"}' > creds/desired
    echo none > creds/desired-seed
    echo '{"theme": "dark", "gone": 1, "app": 1}' > app.json
    ${unitScript false} > out 2>&1 || fail "seed: the merge failed with no seed"
    [ "$(json app.json)" = '{"app":1,"gone":1,"providers":{"p1":{"domain":"demo"}},"theme":"dark"}' ] \
      || fail "seed: a seed of none was taken as BASE: $(cat app.json)"
    ! grep -q "has no BASE yet" out || fail "seed: a seed of none was taken as BASE"
    rm .app.json.config-graft-base
    echo '{"theme": "dark", "gone": 1}' > creds/desired-seed
    echo '{"theme": "dark", "gone": 1, "app": 1}' > app.json
    ${unitScript false} > out 2>&1 || fail "seed: the merge failed"
    [ "$(json app.json)" = '{"app":1,"providers":{"p1":{"domain":"demo"}},"theme":"dark"}' ] \
      || fail "seed: with no basePath, a key the seed held was not pruned: $(cat app.json)"
    grep -q "has no BASE yet" out || fail "seed: the seed was used silently"
    [ "$(json .app.json.config-graft-base)" = '{"theme":"dark"}' ] || fail "seed: BASE was not written"
    echo '{"theme": "dark", "kept": 1}' > creds/desired-seed
    echo '{"theme": "dark", "kept": 1}' > app.json
    ${unitScript false} > out 2>&1 || fail "seed: the second merge failed"
    [ "$(json app.json)" = '{"kept":1,"providers":{"p1":{"domain":"demo"}},"theme":"dark"}' ] \
      || fail "seed: the seed was taken over basePath: $(cat app.json)"
    rm creds/desired-seed

    rm -r creds app.json .app.json.config-graft-base
    mkdir creds
    for spec in ${lib.escapeShellArgs unitStartDropin.credentials}; do
      ln -s "''${spec#*:}" "creds/''${spec%%:*}"
    done
    echo '{"app": 1}' > on.json
    echo '{"theme": "dark", "app": 1}' > off.json
    echo '{"theme": "dark"}' > .off.json.config-graft-base
    ${unitStartDropin.preStart} > out 2>&1 \
      || fail "the unit's ExecStartPre failed"
    [ "$(json on.json)" = '{"app":1,"theme":"dark"}' ] || fail "an active entry was not merged: $(cat on.json)"
    [ "$(json off.json)" = '{"app":1,"theme":"dark"}' ] || fail "an inactive entry was merged: $(cat off.json)"
    echo "unit ExecStartPre ok" > $out
  '';

  # The system activation script with one activation-mode `systemdService` entry,
  # its systemctl a stub that prints `$FAKE_STATE` and exits `$FAKE_STATUS`.
  guardScript =
    (systemModuleConfig
      (
        { config, ... }:
        import ./lib/system.nix {
          inherit config lib pkgs;
          defaultPackage = package;
          unitScoped = true;
          activationWiring = script: { config-graft = script; };
        }
      )
      (_: {
        systemd.package = pkgs.writeShellScriptBin "systemctl" ''
          [ -z "$FAKE_STATE" ] || echo "$FAKE_STATE"
          exit "$FAKE_STATUS"
        '';
        environment.managedJson."app.json" = unitEntry;
      })
    ).system.activationScripts.config-graft;

  # Activation leaves an entry alone while its unit runs, and merges it when the
  # unit is stopped or systemctl cannot tell: with no systemd at all, or in the
  # systemd initrd's chroot, where systemctl prints nothing and exits 0.
  guardRun = pkgs.runCommand "config-graft-module-unit-guard" { nativeBuildInputs = [ pkgs.jq ]; } ''
    fail() { echo "$1"; cat out; exit 1; }
    expect() {
      echo '{"app": 1}' > app.json
      FAKE_STATE=$1 FAKE_STATUS=$2 ${guardScript} > out 2>&1 || fail "state '$1': the activation failed"
      [ "$(jq -cS . app.json)" = "$3" ] || fail "state '$1' (exit $2): got $(cat app.json)"
    }
    left='{"app":1}'
    merged='{"app":1,"theme":"dark"}'
    expect active 0 "$left"
    grep -q "Leaving app.json alone: app is running" out || fail "a running unit was skipped silently"
    expect activating 3 "$left"
    expect reloading 0 "$left"
    expect inactive 3 "$merged"
    expect failed 3 "$merged"
    expect "" 0 "$merged"
    expect "" 1 "$merged"
    echo "unit activation guard ok" > $out
  '';

  # An entry that left the start path: activation takes the `basePath` it left
  # as BASE, deletes it after a merge, and keeps it after a failure or while
  # the unit runs; it never follows a symlinked `basePath`. With no `basePath`
  # and no BASE in the generation, a seed the start path never used is BASE, and
  # the sweep then removes it. A BASE in the generation is left alone. The
  # script is `guardScript`'s, so `$FAKE_STATE` decides whether the unit runs.
  leftoverRun =
    pkgs.runCommand "config-graft-module-leftover-base" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        fail() { echo "$1"; cat out; exit 1; }
        sed "s|/run/config-graft/seeds|$PWD/seeds|g" ${guardScript} > activate
        activate() { FAKE_STATE=$1 FAKE_STATUS=$2 bash ./activate "" "''${3-}" > out 2>&1; }
        base=.app.json.config-graft-base
        echo '{"theme": "dark", "gone": 1}' > $base
        echo '{"theme": "dark", "gone": 1, "app": 1}' > app.json
        activate "" 3 || fail "the merge failed"
        [ "$(jq -cS . app.json)" = '{"app":1,"theme":"dark"}' ] || fail "the leftover basePath was not BASE: $(cat app.json)"
        [ ! -e $base ] || fail "the leftover basePath was not deleted after the merge"
        grep -q "Removed .*the BASE left from its start path" out || fail "the deletion was silent"

        echo '{"theme": "dark", "gone": 1}' > $base
        echo 'not json' > app.json
        ! activate "" 3 || fail "a refused merge did not fail the activation"
        [ -e $base ] || fail "a failed merge deleted the leftover basePath"

        echo '{"theme": "dark", "gone": 1, "app": 1}' > app.json
        activate active 0 || fail "a skipped entry failed"
        [ -e $base ] || fail "a skipped entry deleted the leftover basePath"
        rm $base

        echo '{"theme": "dark", "gone": 1}' > elsewhere.json
        ln -s elsewhere.json $base
        activate "" 3 || fail "the merge with a symlinked basePath failed"
        [ "$(jq -cS . app.json)" = '{"app":1,"gone":1,"theme":"dark"}' ] || fail "a symlinked basePath was followed: $(cat app.json)"
        [ -L $base ] && [ -e elsewhere.json ] || fail "a symlinked basePath was deleted"
        rm $base

        mkdir -p seeds
        echo '{"theme": "dark", "gone": 1}' > seeds/${appSeed}
        activate "" 3 || fail "the merge with an unused seed failed"
        [ "$(jq -cS . app.json)" = '{"app":1,"theme":"dark"}' ] || fail "an unused seed was not BASE: $(cat app.json)"
        [ ! -e seeds/${appSeed} ] || fail "the seed of an entry outside the start path was kept"

        mkdir -p last/config-graft/managed-json
        echo '{"theme": "dark", "gone": 1}' > last-base.json
        ln -s $PWD/last-base.json last/config-graft/${appBaseRel}
        echo '{"theme": "dark", "gone": 1, "app": 1}' > app.json
        activate "" 3 last || fail "the merge with BASE in the generation failed"
        [ "$(jq -cS . app.json)" = '{"app":1,"theme":"dark"}' ] || fail "the generation's BASE was not used: $(cat app.json)"
        [ -L last/config-graft/${appBaseRel} ] || fail "the generation's BASE was deleted"
        echo "leftover basePath ok" > $out
      '';

  # The system activation script with one start-path entry, `app.json`, whose
  # seed goes to the build directory instead of /run.
  seedScript =
    (systemModuleConfig
      (
        { config, ... }:
        import ./lib/system.nix {
          inherit config lib pkgs;
          defaultPackage = package;
          unitScoped = true;
          activationWiring = script: { config-graft = script; };
        }
      )
      (_: {
        environment.managedJson."app.json" = startPathEntry;
      })
    ).system.activationScripts.config-graft;

  appBaseRel = "managed-json/${
    configGraftLib.baseName {
      inherit lib;
      option = "environment.managedJson";
      name = "app.json";
    }
  }";

  # `app.json`'s credential, which names its seed.
  appSeed = "config-graft-json-${builtins.substring 0 16 (builtins.hashString "sha256" "app.json")}";

  # An entry entering the start path: activation copies the previous
  # generation's BASE to its seed while `basePath` is absent, leaves a seed
  # alone when that generation keeps none, and removes it once `basePath` exists.
  seedRun = pkgs.runCommand "config-graft-module-seed" { } ''
    fail() { echo "$1"; exit 1; }
    sed "s|/run/config-graft/seeds|$PWD/seeds|g" ${seedScript} > activate
    seed=seeds/${appSeed}
    mkdir -p last/config-graft/managed-json
    echo '{"theme": "light"}' > last-base.json
    ln -s $PWD/last-base.json last/config-graft/${appBaseRel}

    bash ./activate "" $PWD/last > out 2>&1 || { cat out; fail "the activation failed"; }
    [ "$(cat $seed)" = '{"theme": "light"}' ] || fail "the previous generation's BASE was not seeded"
    [ "$(stat -c %a $seed)" = 400 ] || fail "the seed is not private"
    [ "$(stat -c %a seeds)" = 700 ] || fail "the seed directory is not private"

    mkdir empty
    echo '{"theme": "kept"}' > last-base.json
    bash ./activate "" $PWD/empty > out 2>&1 || { cat out; fail "the activation failed"; }
    mkdir -p empty/config-graft
    bash ./activate "" $PWD/empty > out 2>&1 || { cat out; fail "the activation failed"; }
    [ "$(cat $seed)" = '{"theme": "light"}' ] || fail "a seed was replaced with no BASE to take"

    echo '{"stale": 1}' > seeds/config-graft-json-gone
    bash ./activate "" $PWD/empty > out 2>&1 || { cat out; fail "the activation failed"; }
    [ ! -e seeds/config-graft-json-gone ] || fail "the seed of an entry outside the start path was kept"
    [ -e $seed ] || fail "the sweep removed a current entry's seed"

    echo '{}' > .app.json.config-graft-base
    bash ./activate "" $PWD/last > out 2>&1 || { cat out; fail "the activation failed"; }
    [ ! -e $seed ] || fail "a seed was kept once basePath existed"
    echo "start-path seed ok" > $out
  '';

  # An activation entry's script with `createIfMissing` off or on, as a NixOS
  # `systemdService` entry has it by default and every other entry has it.
  createScript =
    createIfMissing:
    pkgs.writeShellScript "create-${lib.boolToString createIfMissing}" ''
      set -euo pipefail
      run() { "$@"; }
      _i() {
        _fmt=$1
        shift
        printf "$_fmt\n" "$@"
      }
      _prev=""
      ${common.mkEntryReconcileScript {
        inherit lib pkgs;
        format = formatsByName.json;
        desired = pkgs.writeText "desired.json" ''{"theme": "dark"}'';
        entry = entry {
          inherit package createIfMissing;
          settings.theme = "dark";
        };
        target = "app.json";
      }}
    '';

  createRuns =
    pkgs.runCommand "config-graft-module-create-if-missing" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        fail() { echo "$1"; cat out; exit 1; }
        json() { jq -cS . "$1"; }
        ${createScript false} > out 2>&1 || fail "a missing target failed the activation"
        [ ! -e app.json ] || fail "a missing target was created"
        grep -q "Leaving app.json for its app to create" out || fail "a missing target was skipped silently"
        : > app.json
        ${createScript false} > out 2>&1 || fail "an empty target failed the activation"
        [ ! -s app.json ] || fail "an empty target was written"
        echo '{"app": 1}' > app.json
        ${createScript false} > out 2>&1 || fail "the merge failed"
        [ "$(json app.json)" = '{"app":1,"theme":"dark"}' ] || fail "an existing target was not merged: $(cat app.json)"
        rm app.json
        ${createScript true} > out 2>&1 || fail "createIfMissing: the activation failed"
        [ "$(json app.json)" = '{"theme":"dark"}' ] || fail "createIfMissing: a missing target was not created"
        echo "createIfMissing ok" > $out
      '';

  # A generator distinguishable from the default only by what it emits. Under the
  # old `builtins.toJSON` path the entry's `format` was bypassed, so this produced
  # a derivation identical to the default one -- which is exactly the regression
  # this case catches.
  markedPlist = {
    inherit ((pkgs.formats.plist { })) type;
    generate =
      name: value: (pkgs.formats.plist { }).generate name (value // { CustomGeneratorRan = true; });
  };

  # `mkAssertions` for one format's active entries, as a list of the messages of
  # the assertions that *failed* -- empty means the configuration is accepted.
  assertionFailures =
    {
      entries,
      formatName ? "plist",
      darwin ? true,
    }:
    map (a: a.message) (
      builtins.filter (a: !a.assertion) (
        common.mkAssertions {
          inherit lib;
          pkgs = hostPkgs darwin;
          parent = "home";
          format = {
            name = formatName;
            optionName = "managed${lib.toUpper (builtins.substring 0 1 formatName)}${
              builtins.substring 1 (-1) formatName
            }";
          };
          active = lib.mapAttrs (_: entry) entries;
        }
      )
    );

  directoryFlags =
    overrides:
    common.mkDirectoryReconcileScript {
      inherit lib pkgs;
      entry = {
        package = pkgs.hello;
        source = "/source";
        manageRoot = false;
        noOwner = false;
        xattrs = "all";
        whileRunning = whileRunning { };
      }
      // overrides;
      target = "/target";
    };

  # A settings value carrying the ESC 0x1B separator, built via fromJSON so no
  # control byte appears in this file.
  escSettings = {
    NSUserKeyEquivalents = {
      "${builtins.fromJSON ''"\u001b"''}Window" = "@~n";
    };
  };

  cases = [
    {
      # Activation only seeds it (`seedRun`); the generation keeps no BASE for it.
      name = "a start-path entry is merged in its unit's start path, with no BASE in the generation";
      expected = {
        seeds = true;
        basePaths = "";
        preStarts = 1;
        credentials = [
          "config-graft-json-${
            builtins.substring 0 16 (builtins.hashString "sha256" "/srv/b.json")
          }:/run/secrets/b.json"
        ];
        triggers = 1;
        serviceUntouched = [ "ExecStart" ];
        sortsAfterOverrides = true;
        seedCredentials = 2;
        seedFallbacks = 2;
      };
      actual =
        let
          config = unitConfig {
            "/srv/a.json" = startPathEntry;
            "/srv/b.json" = {
              systemdService = "app";
              mode = "startPath";
              source = "/run/secrets/b.json";
            };
          };
          dropin = dropinOf config "app";
        in
        {
          seeds = config.system.activationScripts ? config-graft;
          basePaths = config.system.systemBuilderCommands;
          inherit (dropin) preStarts triggers sortsAfterOverrides;
          seedCredentials = builtins.length (
            builtins.filter (lib.hasInfix "-seed:/run/config-graft/seeds/config-graft-json-") dropin.credentials
          );
          seedFallbacks = builtins.length (builtins.filter (lib.hasSuffix "-seed:none") dropin.seedFallbacks);
          credentials = builtins.filter (lib.hasInfix "/run/secrets") dropin.credentials;
          serviceUntouched = builtins.attrNames config.systemd.services.app.serviceConfig;
        };
    }
    {
      name = "an activation-mode unit entry is reconciled in activation, and restarts its unit";
      expected = {
        baseInGeneration = true;
        preStarts = 0;
        credentials = 0;
        triggers = 1;
      };
      actual =
        let
          config = unitConfig { "/srv/a.json" = unitEntry; };
          dropin = dropinOf config "app";
        in
        {
          baseInGeneration = lib.hasInfix "srv-a.json" config.system.systemBuilderCommands;
          inherit (dropin) preStarts triggers;
          credentials = builtins.length dropin.credentials;
        };
    }
    {
      # Each mode runs two grafts with `unprunedSettings`; both must get the flag.
      name = "a unit entry passes `mergeKeys` to both grafts, in either mode";
      expected = {
        activation = 2;
        startPath = 2;
      };
      actual =
        let
          flags = text: builtins.length (lib.splitString "--merge-key='my servers=-id'" text) - 1;
          activation =
            (systemModuleConfig
              (
                { config, ... }:
                import ./lib/system.nix {
                  inherit config lib pkgs;
                  defaultPackage = package;
                  unitScoped = true;
                  activationWiring = script: { config-graft = script; };
                }
              )
              {
                managedJson."/srv/a.json" = mergeKeyUnitEntry // {
                  mode = "activation";
                };
              }
            ).system.activationScripts.config-graft;
        in
        {
          activation = flags activation.text;
          startPath = flags mergeKeyUnitScript.text;
        };
    }
    {
      name = "a start-path entry beside an activation entry leaves only the latter in activation";
      expected = {
        activation = true;
        unitInActivation = false;
      };
      actual =
        let
          config = unitConfig {
            "/srv/a.json" = startPathEntry;
            "/etc/b.json".settings.a = 1;
          };
        in
        {
          activation = config.system.activationScripts ? config-graft;
          unitInActivation = lib.hasInfix "srv-a.json" config.system.systemBuilderCommands;
        };
    }
    {
      # A `source` stands in for `settings` alone, so it exempts no unprunedSettings.
      name = "an XML-illegal character in unprunedSettings is rejected with `binary = false`, even beside a source, and accepted with `binary = true`";
      expected = {
        xml = true;
        binary = false;
        beside-source = true;
      };
      actual =
        lib.mapAttrs
          (
            _: entryOptions:
            builtins.any (lib.hasInfix "has `unprunedSettings` holding a") (
              failedAssertions (unprunedPlistConfig entryOptions)
            )
          )
          {
            xml.binary = false;
            binary.binary = true;
            beside-source = {
              binary = false;
              mode = "startPath";
              source = "/run/secrets/app.plist";
              settings = { };
            };
          };
    }
    {
      # An entry is active with `unprunedSettings` alone, so it is merged rather
      # than dropped without a word.
      name = "an entry with only unprunedSettings is merged in either mode, and needs `systemdService`";
      expected = {
        startPath = {
          preStarts = 1;
          credentials = 2;
          triggers = 2;
        };
        activation = {
          baseInGeneration = true;
          triggers = 2;
        };
        withoutUnit = true;
      };
      actual =
        let
          unpruned = {
            systemdService = "app";
            unprunedSettings.providers.p1.domain = "demo";
          };
          startPath = dropinOf (unitConfig {
            "/srv/a.json" = unpruned // {
              mode = "startPath";
            };
          }) "app";
          activation = unitConfig { "/srv/a.json" = unpruned; };
        in
        {
          startPath = {
            inherit (startPath) preStarts triggers;
            credentials = builtins.length startPath.credentials;
          };
          activation = {
            baseInGeneration = lib.hasInfix "srv-a.json" activation.system.systemBuilderCommands;
            inherit (dropinOf activation "app") triggers;
          };
          withoutUnit = builtins.any (lib.hasInfix "unprunedSettings is set without") (
            failedAssertions (unitConfig {
              "/srv/a.json".unprunedSettings.x = 1;
            })
          );
        };
    }
    {
      name = "unit entries' assertions";
      expected = {
        accepted = [ ];
        runtimeSource = true;
        runtimeSourceWithoutUnit = true;
        startPathWithoutUnit = true;
        unprunedWithoutUnit = true;
        overlap = true;
        skip = true;
        suffix = true;
        stopIfChanged = true;
        restartIfChanged = true;
        reloadIfChanged = true;
        refuseManualStop = true;
        onlyManualStart = true;
        startPathIgnoresFlags = false;
        confinement = true;
        confinementActivation = false;
        dynamicUser = true;
        dynamicUserString = true;
        stateDirectory = true;
        otherStateDirectory = true;
        privateStateDirectory = true;
        runtimeDirectory = true;
        cacheDirectory = true;
        logsDirectory = true;
        besideStateDirectory = false;
        startPathInStateDirectory = false;
        relativeBasePath = true;
        sharedBasePath = true;
        basePathIsTarget = true;
      };
      actual =
        let
          failsWith =
            app: entries: needle:
            builtins.any (lib.hasInfix needle) (
              failedAssertions (
                nixosConfig (_: {
                  systemd.services.app = lib.recursiveUpdate { serviceConfig.ExecStart = "/bin/app"; } app;
                  environment.managedJson = entries;
                })
              )
            );
          fails = failsWith { };
          activationIn = target: { ${target} = unitEntry; };
          inUnitDirectory = "systemd sets up for `app` only at its start";
        in
        {
          accepted = failedAssertions (unitConfig {
            "/srv/a.json" = startPathEntry // {
              unprunedSettings.providers.p1.domain = "demo";
              settings.providers.p1.token = "t";
            };
            "/srv/b.json" = {
              systemdService = "app";
              mode = "startPath";
              source = "/run/secrets/b.json";
            };
            "/srv/c.json" = unitEntry;
          });
          runtimeSource = fails {
            "/srv/a.json" = {
              systemdService = "app";
              source = "/run/secrets/a.json";
            };
          } "a path outside";
          runtimeSourceWithoutUnit = fails { "/srv/a.json".source = "/run/secrets/a.json"; } "a path outside";
          startPathWithoutUnit = fails {
            "/srv/a.json" = {
              mode = "startPath";
              settings.a = 1;
            };
          } ".mode is \"startPath\" without";
          unprunedWithoutUnit = fails {
            "/srv/a.json" = {
              settings.a = 1;
              unprunedSettings.b = 1;
            };
          } "unprunedSettings is set without";
          overlap = fails {
            "/srv/a.json" = unitEntry // {
              unprunedSettings.theme = "light";
            };
          } "sets theme in both";
          skip = fails {
            "/srv/a.json" = unitEntry // {
              whileRunning.skip = [ "app" ];
            };
          } "whileRunning.skip";
          suffix = fails {
            "/srv/a.json" = unitEntry // {
              systemdService = "app.service";
            };
          } "; name the service without";
          stopIfChanged = failsWith {
            stopIfChanged = false;
          } (activationIn "/srv/a.json") "keep stopIfChanged";
          restartIfChanged = failsWith {
            restartIfChanged = false;
          } (activationIn "/srv/a.json") "keep stopIfChanged";
          reloadIfChanged = failsWith {
            reloadIfChanged = true;
          } (activationIn "/srv/a.json") "keep stopIfChanged";
          refuseManualStop = failsWith {
            unitConfig.RefuseManualStop = true;
          } (activationIn "/srv/a.json") "sets RefuseManualStop or X-OnlyManualStart";
          onlyManualStart = failsWith {
            unitConfig.X-OnlyManualStart = "yes";
          } (activationIn "/srv/a.json") "sets RefuseManualStop or X-OnlyManualStart";
          confinement = failsWith {
            confinement.enable = true;
          } { "/srv/a.json" = startPathEntry; } "which sets confinement.enable";
          confinementActivation = failsWith {
            confinement.enable = true;
          } (activationIn "/srv/a.json") "which sets confinement.enable";
          startPathIgnoresFlags = failsWith {
            stopIfChanged = false;
            reloadIfChanged = true;
          } { "/srv/a.json" = startPathEntry; } "keep stopIfChanged";
          dynamicUser = failsWith {
            serviceConfig.DynamicUser = true;
          } (activationIn "/srv/a.json") "has a DynamicUser";
          dynamicUserString = failsWith {
            serviceConfig.DynamicUser = "yes";
          } (activationIn "/srv/a.json") "has a DynamicUser";
          stateDirectory = failsWith {
            serviceConfig.StateDirectory = "app";
          } (activationIn "/var/lib/app/a.json") inUnitDirectory;
          otherStateDirectory = failsWith {
            serviceConfig.StateDirectory = [ "other app:0700" ];
          } (activationIn "/var/lib/app/a.json") inUnitDirectory;
          privateStateDirectory = failsWith {
            serviceConfig.StateDirectory = "app";
          } (activationIn "/var/lib/private/app/a.json") inUnitDirectory;
          runtimeDirectory = failsWith {
            serviceConfig.RuntimeDirectory = "app";
          } (activationIn "/run/app/a.json") inUnitDirectory;
          cacheDirectory = failsWith {
            serviceConfig.CacheDirectory = "app";
          } (activationIn "/var/cache/app/a.json") inUnitDirectory;
          logsDirectory = failsWith {
            serviceConfig.LogsDirectory = "app";
          } (activationIn "/var/log/app/a.json") inUnitDirectory;
          besideStateDirectory = failsWith {
            serviceConfig.StateDirectory = "app";
          } (activationIn "/var/lib/application/a.json") inUnitDirectory;
          startPathInStateDirectory = failsWith {
            serviceConfig = {
              DynamicUser = true;
              StateDirectory = "app";
            };
          } { "/var/lib/app/a.json" = startPathEntry; } "only at";
          relativeBasePath = fails {
            "/srv/a.json" = startPathEntry // {
              basePath = "base.json";
            };
          } "which is\nnot an absolute path";
          sharedBasePath = fails {
            "/srv/a.json" = startPathEntry // {
              basePath = "/srv/base.json";
            };
            "/srv/b.json" = startPathEntry // {
              basePath = "/srv/base.json";
            };
          } "share the basePath";
          basePathIsTarget = fails {
            "/srv/a.json" = startPathEntry // {
              basePath = "/srv/b.json";
            };
            "/srv/b.json".settings.a = 1;
          } "the target of\na managed entry";
        };
    }
    {
      name = "a `systemdService` with no ExecStart in the configuration warns";
      expected = {
        misspelt = true;
        defined = [ ];
      };
      actual = {
        misspelt =
          builtins.any (lib.hasInfix "`systemdService = \"nosuch\"` names a service with no ExecStart")
            (
              (unitConfig {
                "/srv/a.json" = unitEntry // {
                  systemdService = "nosuch";
                };
              }).warnings
            );
        defined = (unitConfig { "/srv/a.json" = unitEntry; }).warnings;
      };
    }
    {
      # The module adds nothing to `systemd.services`, only a drop-in in
      # `systemd.packages`, so an entry may read anything of its own unit:
      # `serviceConfig` and `unitConfig` are `attrsOf`, which force every
      # definition to read any one key, and the unit's text holds them all.
      name = "on real NixOS, entries reading their own unit evaluate in either mode, and merge after preStart";
      expected = {
        evaluates = true;
        unitPreStarts = 1;
        preStartInUnit = true;
        mergeInDropin = true;
      };
      actual =
        let
          config = realNixosConfig (
            { config, ... }:
            let
              inherit (config.systemd) services units;
            in
            {
              systemd.services = {
                other.serviceConfig.ExecStart = "/bin/other";
                ma = {
                  serviceConfig = {
                    ExecStart = "/bin/ma";
                    DynamicUser = true;
                    StateDirectory = "ma";
                  };
                  preStart = "echo pre";
                };
                hass.serviceConfig = {
                  ExecStart = "/bin/hass";
                  User = "hass";
                };
              };
              environment.managedJson = {
                "/etc/app/a.json".settings.exec = services.other.serviceConfig.ExecStart;
                "/var/lib/ma/settings.json" = {
                  systemdService = "ma";
                  mode = "startPath";
                  settings = {
                    dir = services.ma.serviceConfig.StateDirectory;
                    after = services.ma.unitConfig.After or "none";
                    keys = builtins.attrNames services.ma.serviceConfig;
                    unitText = builtins.stringLength units."ma.service".text;
                  };
                };
                "/var/lib/hass/http" = {
                  systemdService = "hass";
                  settings = {
                    user = services.hass.serviceConfig.User;
                    after = services.hass.unitConfig.After or "none";
                    unitText = builtins.stringLength units."hass.service".text;
                  };
                };
              };
            }
          );
          unitPreStarts = config.systemd.services.ma.serviceConfig.ExecStartPre;
        in
        {
          evaluates = builtins.isString config.system.build.toplevel.drvPath;
          unitPreStarts = builtins.length unitPreStarts;
          preStartInUnit = lib.hasInfix "ma-pre-start" (builtins.head unitPreStarts);
          mergeInDropin = lib.hasInfix "config-graft-ma" (dropinOf config "ma").preStart;
        };
    }
    {
      # The assertion reads the unit's `serviceConfig`; on real NixOS that must
      # fail the build with its message, not recurse, even for entries whose
      # `settings` read the same keys.
      name = "on real NixOS, an activation entry of a DynamicUser unit or in its directories fails its assertion";
      expected = {
        dynamicUser = true;
        privateStateDirectory = true;
        stateDirectory = true;
        runtimeDirectory = true;
        cacheDirectory = true;
        logsDirectory = true;
        staticUser = false;
      };
      actual =
        let
          config = realNixosConfig (
            { config, ... }:
            {
              systemd.services = {
                ma.serviceConfig = {
                  ExecStart = "/bin/ma";
                  DynamicUser = true;
                  StateDirectory = "ma";
                };
                st.serviceConfig = {
                  ExecStart = "/bin/st";
                  User = "st";
                  StateDirectory = "st";
                  RuntimeDirectory = "st";
                  CacheDirectory = "st";
                  LogsDirectory = "st";
                };
                hass.serviceConfig = {
                  ExecStart = "/bin/hass";
                  User = "hass";
                };
              };
              environment.managedJson = {
                "/srv/ma.json" = {
                  systemdService = "ma";
                  settings.dir = config.systemd.services.ma.serviceConfig.StateDirectory;
                };
                "/var/lib/private/ma/a.json" = {
                  systemdService = "ma";
                  settings.a = 1;
                };
                "/var/lib/st/a.json" = {
                  systemdService = "st";
                  settings.user = config.systemd.services.st.serviceConfig.User;
                };
                "/run/st/a.json" = {
                  systemdService = "st";
                  settings.a = 1;
                };
                "/var/cache/st/a.json" = {
                  systemdService = "st";
                  settings.a = 1;
                };
                "/var/log/st/a.json" = {
                  systemdService = "st";
                  settings.a = 1;
                };
                "/var/lib/hass/http" = {
                  systemdService = "hass";
                  settings.user = config.systemd.services.hass.serviceConfig.User;
                };
              };
            }
          );
          refused =
            target: needle:
            builtins.any (
              message:
              lib.hasInfix "\"${target}\" is merged during activation" message && lib.hasInfix needle message
            ) (failedAssertions config);
        in
        {
          dynamicUser = refused "/srv/ma.json" "has a DynamicUser";
          privateStateDirectory = refused "/var/lib/private/ma/a.json" "under `/var/lib/private/ma`";
          stateDirectory = refused "/var/lib/st/a.json" "under `/var/lib/st`";
          runtimeDirectory = refused "/run/st/a.json" "under `/run/st`";
          cacheDirectory = refused "/var/cache/st/a.json" "under `/var/cache/st`";
          logsDirectory = refused "/var/log/st/a.json" "under `/var/log/st`";
          staticUser = refused "/var/lib/hass/http" "";
        };
    }
    {
      name = "nix-darwin and home-manager have no `systemdService` option";
      expected = {
        darwin = false;
        home = false;
        darwinWithoutUnit = true;
        homeWithoutUnit = true;
      };
      actual =
        let
          evaluates = config: (builtins.tryEval (builtins.length config.assertions)).success;
          withoutUnit = removeAttrs unitEntry [ "systemdService" ];
        in
        {
          darwin = evaluates (systemConfig {
            managedJson."/srv/a.json" = unitEntry;
          });
          home = evaluates (hmConfig {
            managedJson."a.json" = unitEntry;
          });
          darwinWithoutUnit = evaluates (systemConfig {
            managedJson."/srv/a.json" = withoutUnit;
          });
          homeWithoutUnit = evaluates (hmConfig {
            managedJson."a.json" = withoutUnit;
          });
        };
    }
    {
      name = "overlappingKeys descends into shared attribute sets only";
      expected = [
        "a.b"
        "c"
      ];
      actual =
        common.overlappingKeys lib
          {
            a = {
              b = 1;
              x = 1;
            };
            c = [ 1 ];
            d = 1;
          }
          {
            a = {
              b = 2;
              y = 1;
            };
            c = {
              z = 1;
            };
          };
    }
    {
      name = "a null entry stays active and keeps its empty DESIRED as its BASE";
      expected = {
        json = "{}";
        tree = "empty-directory";
        active = true;
        system = true;
        systemJson = true;
      };
      actual =
        let
          home = hmConfig {
            managedJson."gone.json".settings = null;
            managedDirectory.tree.source = null;
          };
          system = systemConfig {
            managedDirectory."/srv/tree".source = null;
            managedJson."/etc/gone.json".settings = null;
          };
          emptyJson = common.mkDesired {
            inherit lib pkgs;
            format = formatsByName.json;
            name = "/etc/gone.json";
            entry = entry { settings = null; };
          };
        in
        {
          json = (homeBaseLinks home)."managed-json/gone.json".text;
          tree = (homeBaseLinks home)."managed-directory/tree".name;
          active = home.home.activation ? managedJson;
          system = lib.hasInfix (builtins.unsafeDiscardStringContext "${pkgs.emptyDirectory} \"$out\"/config-graft/managed-directory/") system.system.systemBuilderCommands;
          systemJson = lib.hasInfix (builtins.unsafeDiscardStringContext "${emptyJson} \"$out\"/config-graft/managed-json/") system.system.systemBuilderCommands;
        };
    }
    {
      name = "an entry with empty settings and no source does nothing, on both platforms";
      expected = {
        activation = false;
        homeFiles = { };
        systemBase = false;
        systemScript = false;
      };
      actual =
        let
          home = hmConfig { managedJson."idle.json".settings = { }; };
          system = systemConfig { managedJson."/etc/idle.json".settings = { }; };
        in
        {
          activation = home.home.activation ? managedJson;
          homeFiles = homeBaseLinks home;
          systemBase = system.system.systemBuilderCommands != "";
          systemScript = system.system.activationScripts ? config-graft;
        };
    }
    {
      name = "a target that home.file or environment.etc also manages is refused";
      expected = {
        home = [
          "app.json"
          "moved.json"
          "tree"
        ];
        homeFiles = [
          "`home.file.\"app.json\"`"
          "`home.file.moved`"
          "`home.file.tree`"
        ];
        system = [
          "/etc/app.json"
          "/etc/tree"
        ];
      };
      actual =
        let
          overlapMessages = config: builtins.filter (lib.hasInfix "both manage") (failedAssertions config);
          overlaps =
            config:
            lib.sort lib.lessThan (
              map (
                message: builtins.head (lib.splitString "`" (lib.last (lib.splitString "both manage `" message)))
              ) (overlapMessages config)
            );
          home = hmConfig {
            file."app.json".text = "{}";
            file.tree.source = "/source";
            managedJson."app.json".settings.a = 1;
            managedJson."own.json".settings.a = 1;
            managedJson."idle.json".settings = { };
            file."idle.json".text = "{}";
            managedDirectory.tree.source = pkgs.emptyDirectory;
            file.moved = {
              target = "moved.json";
              text = "{}";
            };
            managedJson."moved.json".settings.a = 1;
            file."away.json" = {
              target = "elsewhere.json";
              text = "{}";
            };
            managedJson."away.json".settings.a = 1;
            file."off.json" = {
              enable = false;
              text = "{}";
            };
            managedJson."off.json".settings.a = 1;
          };
        in
        {
          home = overlaps home;
          homeFiles = lib.sort lib.lessThan (
            map (message: builtins.head (lib.splitString " and a config-graft" message)) (overlapMessages home)
          );
          system = overlaps (systemConfig {
            etc.app.target = "app.json";
            etc.tree.target = "tree";
            managedJson."/etc/app.json".settings.a = 1;
            managedJson."/etc/own.json".settings.a = 1;
            managedJson."/etc/idle.json".settings = { };
            etc.idle.target = "idle.json";
            managedDirectory."/etc/tree".source = pkgs.emptyDirectory;
          });
        };
    }
    {
      name = "a home-manager target under $HOME is taken relative to it, and one outside is refused";
      expected = {
        target = true;
        overlap = [ "`home.file.\".config/abs.json\"`" ];
        outside = [
          "home.managedDirectory.\"/srv/tree\""
          "home.managedJson.\"/etc/app.json\""
        ];
      };
      actual =
        let
          home = hmConfig {
            managedJson."/home/probe/.config/abs.json".settings.a = 1;
            file.".config/abs.json".text = "{}";
            managedJson."/etc/app.json".settings.a = 1;
            managedDirectory."/srv/tree".source = pkgs.emptyDirectory;
            managedPlist."/Library/Preferences/com.example.app.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
          };
          failed = failedAssertions home;
        in
        {
          target = lib.hasInfix "_target=/home/probe/.config/abs.json\n" home.home.activation.managedJson.data;
          overlap = map (message: builtins.head (lib.splitString " and a config-graft" message)) (
            builtins.filter (lib.hasInfix "both manage") failed
          );
          outside = lib.sort lib.lessThan (
            map (message: builtins.head (lib.splitString ".target is" message)) (
              builtins.filter (lib.hasInfix "outside the home") failed
            )
          );
        };
    }
    {
      name = "two entries with one target or cfprefsd domain are refused, across formats";
      expected = {
        home = [
          "home.managedJson.\"app.json\" and home.managedYaml.\"moved\" reconcile the same target `app.json`"
          "home.managedJson.\"tree\" and home.managedDirectory.\"tree\" reconcile the same target `tree`"
          "home.managedPlist.\"a.plist\" and home.managedPlist.\"b.plist\" reconcile the same cfprefsd domain `com.example.app`"
        ];
        system = [
          "environment.managedJson.\"/etc/app.json\" and environment.managedToml.\"/etc/other.toml\" reconcile the same target `/etc/app.json`"
          "environment.managedPlist.\"/Library/Preferences/a.plist\" and environment.managedPlist.\"/Library/Preferences/b.plist\" reconcile the same cfprefsd domain `/Library/Preferences/com.example.app`"
        ];
      };
      actual =
        let
          shared =
            config:
            lib.sort lib.lessThan (
              map (
                message: builtins.head (lib.splitString "," (builtins.replaceStrings [ "\n" ] [ " " ] message))
              ) (builtins.filter (lib.hasInfix "reconcile the same") (failedAssertions config))
            );
        in
        {
          home = shared (hmConfig {
            managedJson."app.json".settings.a = 1;
            managedYaml.moved = {
              target = "/home/probe/app.json";
              settings.a = 1;
            };
            managedJson.tree.settings.a = 1;
            managedDirectory.tree.source = pkgs.emptyDirectory;
            managedJson."own.json".settings.a = 1;
            managedToml.idle = {
              target = "app.json";
              settings = { };
            };
            managedPlist."a.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
            managedPlist."b.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
            managedPlist."c.plist" = {
              cfprefsdDomain = "com.example.other";
              settings.a = 1;
            };
          });
          system = shared (systemConfig {
            managedJson."/etc/app.json".settings.a = 1;
            managedToml."/etc/other.toml" = {
              target = "/etc/app.json";
              settings.a = 1;
            };
            managedJson."/etc/own.json".settings.a = 1;
            managedPlist."/Library/Preferences/a.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
            managedPlist."/Library/Preferences/b.plist" = {
              cfprefsdDomain = "/Library/Preferences/com.example.app";
              settings.a = 1;
            };
          });
        };
    }
    {
      name = "home-manager gives a/b.json and a-b.json their own BASE";
      expected = [
        "managed-json/a-b.json"
        "managed-json/a\\x2db.json"
      ];
      actual = builtins.attrNames (
        homeBaseLinks (hmConfig {
          managedJson."a/b.json".settings.a = 1;
          managedJson."a-b.json".settings.a = 1;
        })
      );
    }
    {
      name = "two entries that are one path once simplified are refused, on both platforms";
      expected = [
        1
        1
      ];
      actual = [
        (builtins.length (
          builtins.filter (lib.hasInfix "share\nthe BASE path") (
            failedAssertions (hmConfig {
              managedJson."a.json".settings.a = 1;
              managedJson."./a.json".settings.a = 2;
              managedJson."a-b.json".settings.a = 1;
            })
          )
        ))
        (builtins.length (
          builtins.filter (lib.hasInfix "share\nthe BASE path") (
            failedAssertions (systemConfig {
              managedDirectory."/srv/tree".source = pkgs.emptyDirectory;
              managedDirectory."/srv//tree".source = pkgs.emptyDirectory;
            })
          )
        ))
      ];
    }
    {
      # `tryEval` cannot read the message, only that evaluation stops.
      name = "an entry name with a `..` that cannot be resolved is refused";
      expected = false;
      actual =
        (builtins.tryEval (
          builtins.attrNames (
            homeBaseLinks (hmConfig {
              managedJson."a/../b.json".settings.a = 1;
            })
          )
        )).success;
    }
    {
      name = "a relative system target is rejected, and a domain entry's ignored one is not";
      expected = 2;
      actual = builtins.length (
        builtins.filter (lib.hasInfix ".target is `") (
          failedAssertions (systemConfig {
            managedJson."etc/app.json".settings.a = 1;
            managedDirectory."srv/tree".source = pkgs.emptyDirectory;
            managedJson."/etc/ok.json".settings.a = 1;
            managedPlist."com.example.app" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
          })
        )
      );
    }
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
      # A path literal outside the store is what a non-flake configuration passes;
      # interpolating it copies it in, so the type must take it.
      name = "a source outside the store is refused, and a path literal or store path is not";
      expected = {
        file = [
          true
          true
          true
          false
        ];
        directory = [
          true
          true
          true
          false
        ];
      };
      actual =
        let
          candidates = [
            /home/me/app.json
            spacedSource
            spacedSourceFile
            "/home/me/My Configs/app.json"
          ];
        in
        {
          file = map (sourceAccepted (plistEntryType "home")) candidates;
          directory = map (sourceAccepted (directoryEntryType "environment")) candidates;
        };
    }
    {
      name = "a cfprefsd entry quotes a source path holding a space";
      expected = true;
      actual = lib.hasInfix (builtins.unsafeDiscardStringContext "_desired='${spacedSourceFile}'") (
        common.mkEntryReconcileScript {
          inherit lib pkgs;
          format.name = "plist";
          entry = entry { cfprefsdDomain = "com.example.app"; };
          desired = spacedSourceFile;
          target = "/target.plist";
        }
      );
    }
    {
      name = "settings and source together are rejected";
      expected = 1;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          settings.a = 1;
          source = "/prebuilt.plist";
        };
      });
    }
    {
      name = "an XML-illegal character with `binary = false` is rejected";
      expected = 1;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          settings = escSettings;
          binary = false;
        };
      });
    }
    {
      name = "the same settings with `binary = true` are accepted";
      expected = 0;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          settings = escSettings;
          binary = true;
        };
      });
    }
    {
      name = "a non-character with `binary = false` is rejected";
      expected = 1;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          # U+FFFF: refused by the writer like a C0 control, but `toJSON` renders
          # it raw rather than as an escape.
          settings.a = builtins.fromJSON ''"\uFFFF"'';
          binary = false;
        };
      });
    }
    {
      name = "a carriage return is accepted with `binary = false`";
      expected = 0;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          # The writer emits a CR as `&#13;`, which XML carries, so unlike the ESC
          # above this needs no binary DESIRED.
          settings.a = "line1\rline2";
          binary = false;
        };
      });
    }
    {
      name = "ordinary settings are accepted with `binary = false`";
      expected = 0;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          settings.a = "a plain string\twith a tab";
          binary = false;
        };
      });
    }
    {
      name = "managedDirectory maps manageRoot/noOwner/xattrs to flags";
      expected = true;
      actual =
        let
          script = directoryFlags {
            manageRoot = true;
            noOwner = true;
            xattrs = "safe";
          };
        in
        lib.hasInfix "--manage-root" script
        && lib.hasInfix "--no-owner" script
        && lib.hasInfix "--xattrs safe" script;
    }
    {
      name = "managedDirectory omits every flag when all are off";
      expected = false;
      actual =
        let
          script = directoryFlags { };
        in
        lib.hasInfix "--manage-root" script
        || lib.hasInfix "--no-owner" script
        || lib.hasInfix "--xattrs" script;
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
      name = "file path honours `binary = true`";
      expected = true;
      actual = lib.hasInfix " --plist-format binary" (script {
        binary = true;
      });
    }
    {
      # Without the flag the run follows the target's own encoding, which is what
      # keeps a binary Preferences file binary (issue #43).
      name = "file path omits the flag when `binary` is false";
      expected = false;
      actual = lib.hasInfix " --plist-format" (script {
        binary = false;
      });
    }
    {
      name = "file path passes `--follow-symlinks` when `followSymlinks` is set";
      expected = true;
      actual = lib.hasInfix " --follow-symlinks" (script {
        followSymlinks = true;
      });
    }
    {
      name = "file path omits `--follow-symlinks` by default";
      expected = false;
      actual = lib.hasInfix "--follow-symlinks" (script { });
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
      name = "file path passes each `mergeKeys` spec as its own `--merge-key=`";
      expected = true;
      actual = lib.hasInfix " --merge-key=-id --merge-key='my servers=name'" (script {
        mergeKeys = [
          "-id"
          "my servers=name"
        ];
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
      name = "no `--merge-key` by default";
      expected = false;
      actual = lib.hasInfix "--merge-key" (script { });
    }
    {
      name = "`mergeKeys` defaults to empty";
      expected = [ ];
      actual = (resolvedEntry "home" { settings.a = 1; }).mergeKeys;
    }
    {
      # Through the real module and a non-plist entry, so the option cannot move
      # into the plist-only block unnoticed.
      name = "a home-manager managedJson entry maps `mergeKeys` to the flag";
      expected = true;
      actual = lib.hasInfix " --merge-key=name" hmActivation.managedJson.data;
    }
    {
      name = "`followSymlinks` defaults to false";
      expected = false;
      actual = (resolvedEntry "home" { settings.a = 1; }).followSymlinks;
    }
    {
      # Through the real module and a non-plist entry, so the option cannot move
      # into the plist-only block unnoticed.
      name = "a home-manager managedJson entry maps `followSymlinks` to the flag";
      expected = true;
      actual = lib.hasInfix " --follow-symlinks" hmActivation.managedJson.data;
    }
    {
      name = "home-manager runs byte-format and directory entries after linkGeneration";
      expected = {
        managedJson = [
          "writeBoundary"
          "linkGeneration"
        ];
        managedDirectory = [
          "writeBoundary"
          "linkGeneration"
        ];
      };
      actual = lib.mapAttrs (_: activation: activation.after) hmActivation;
    }
    {
      name = "a binary DESIRED runs the entry's own `format` generator";
      expected = true;
      actual =
        desiredDrv {
          binary = true;
          format = markedPlist;
        } != desiredDrv { binary = true; };
    }
    {
      name = "`binary` defaults to true for a cfprefsdDomain entry";
      expected = true;
      actual = resolvedBinary { cfprefsdDomain = "com.example.app"; };
    }
    {
      name = "`binary` defaults to false for a plain file entry";
      expected = false;
      actual = resolvedBinary { settings.a = 1; };
    }
    {
      name = "an explicit `binary = false` still wins on a domain entry";
      expected = false;
      actual = resolvedBinary {
        cfprefsdDomain = "com.example.app";
        binary = false;
      };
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
      actual = map common.systemDomain [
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
    {
      name = "a home entry documents its package default as the module's";
      expected = "config.home.managed.package";
      actual = packageDefaultText (plistEntryType "home");
    }
    {
      name = "a system entry documents its package default as the module's";
      expected = "config.environment.managed.package";
      actual = packageDefaultText (plistEntryType "environment");
    }
    {
      name = "a home managedDirectory entry documents its package default as the module's";
      expected = "config.home.managed.package";
      actual = packageDefaultText (directoryEntryType "home");
    }
    {
      name = "a system managedDirectory entry documents its package default as the module's";
      expected = "config.environment.managed.package";
      actual = packageDefaultText (directoryEntryType "environment");
    }
    {
      # A non-root activation can't chown files to root, a store tree's owner.
      name = "managedDirectory.noOwner defaults to true under home-manager and false on a system";
      expected = {
        home = true;
        system = false;
      };
      actual = {
        home =
          (hmConfig { managedDirectory.tree.source = pkgs.emptyDirectory; })
          .home.managedDirectory.tree.noOwner;
        system =
          (systemConfig { managedDirectory."/srv/tree".source = pkgs.emptyDirectory; })
          .environment.managedDirectory."/srv/tree".noOwner;
      };
    }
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
      name = "NixOS records /etc/static before the etc step and reconciles after it, classic or overlay";
      expected = {
        classic = {
          count = 2;
          recordedBefore = true;
          recordedAfter = false;
          reconciledAfter = true;
        };
        overlay = {
          count = 2;
          recordedBefore = true;
          recordedAfter = false;
          reconciledAfter = true;
        };
      };
      actual =
        let
          check =
            overlay:
            let
              parts = splitAtEtc (nixosActivateScript overlay);
              recorded = "_configGraftEtcStatic=$(readlink -f /etc/static)";
            in
            {
              inherit (parts) count;
              recordedBefore = lib.hasInfix recorded parts.before;
              recordedAfter = lib.hasInfix recorded parts.after;
              reconciledAfter = lib.hasInfix "\"$systemConfig\" \"$_configGraftEtcStatic\"" parts.after;
            };
        in
        {
          classic = check false;
          overlay = check true;
        };
    }
    {
      # An empty /etc/config-graft marks a generation activated with no entries, so
      # the next generation's new entries start from an empty BASE.
      # NixOS activates with no entries too, to sweep the seeds of entries that
      # left the start path.
      name = "NixOS links /etc/config-graft and activates even with no entries, and nix-darwin never does";
      expected = {
        nixos = true;
        darwin = false;
        nixosActivates = true;
        darwinActivates = false;
      };
      actual = {
        nixos = (nixosConfig { }).environment.etc ? config-graft;
        darwin =
          (systemConfig { managedJson."/srv/app.json".settings.a = 1; }).environment.etc ? config-graft;
        nixosActivates = (nixosConfig { }).system.activationScripts ? config-graft;
        darwinActivates = (systemConfig { }).system.activationScripts ? config-graft;
      };
    }
    {
      # `environment.etc` sits outside the module's config condition, which runs
      # `isActive` on every entry and would recurse through an entry reading it.
      name = "an entry whose source reads environment.etc evaluates, on NixOS and nix-darwin";
      expected = {
        nixos = [
          "app.json"
          "config-graft"
        ];
        darwin = [ "app.json" ];
      };
      actual =
        let
          etcNames =
            moduleConfig:
            builtins.attrNames
              (moduleConfig (
                { config, ... }:
                {
                  environment.etc."app.json".source = pkgs.writeText "app.json" "{}";
                  environment.managedJson."/srv/app.json".source = config.environment.etc."app.json".source;
                }
              )).environment.etc;
        in
        {
          nixos = etcNames nixosConfig;
          darwin = etcNames systemConfig;
        };
    }
    {
      # `home.file`'s names don't depend on which entries are active, which runs
      # `isActive` and so reads each entry's `source` and `settings`.
      name = "an entry whose source or settings reads home.file evaluates";
      expected = {
        source = [ ];
        settings = [ ];
      };
      actual =
        let
          evaluated =
            module:
            let
              config = hmConfig module;
            in
            builtins.deepSeq [
              (builtins.attrNames config.home.file)
              config.home.activation.managedJson.data
              config.home.file.".local/state/config-graft/base".source.drvPath
            ] (failedAssertions config);
        in
        {
          source = evaluated (
            { config, ... }:
            {
              home.file."x".source = pkgs.writeText "x.json" "{}";
              home.managedJson."app.json".source = config.home.file."x".source;
            }
          );
          settings = evaluated (
            { config, ... }:
            {
              home.file."x".text = "x";
              home.managedJson."app.json".settings.a = config.home.file."x".text;
            }
          );
        };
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

  failures = builtins.filter (c: c.actual != c.expected) cases;
  report = c: "  ${c.name}: expected ${builtins.toJSON c.expected}, got ${builtins.toJSON c.actual}";
in
assert lib.assertMsg (failures == [ ]) (
  "module assertions failed:\n" + lib.concatMapStringsSep "\n" report failures
);
pkgs.runCommand "config-graft-module-tests" { } ''
  echo "${toString (builtins.length cases)} module assertions passed" > $out
  cat ${binaryTargetRun} >> $out
  cat ${domainRuns} >> $out
  cat ${runningRuns} >> $out
  cat ${patternRuns} >> $out
  cat ${homeFileMigrationRun} >> $out
  cat ${mergeKeyRun} >> $out
  cat ${restartRuns} >> $out
  cat ${failingSystemRun} >> $out
  cat ${bootBaseRun} >> $out
  cat ${spacedNameRun} >> $out
  cat ${spacedSourceRun} >> $out
  cat ${yamlDefaultRun} >> $out
  cat ${removeRuns} >> $out
  cat ${unitRun} >> $out
  cat ${createRuns} >> $out
  cat ${guardRun} >> $out
  cat ${homeBaseRun} >> $out
  cat ${leftoverRun} >> $out
  cat ${seedRun} >> $out
  cat ${unprunedBinaryRun} >> $out
''
