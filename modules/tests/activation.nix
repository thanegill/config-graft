# Where each platform runs the entries, and the BASE link each entry keeps: read,
# replaced only once the entry has applied, and removed with the entry.
{ t }:
let
  inherit (t)
    fileReconcile
    entry
    hmConfig
    homeActivationContext
    lib
    nixosConfig
    package
    pkgs
    realNixosConfig
    splitAtEtc
    stubDefaults
    stubOsascript
    systemConfig
    systemSinkEval
    darwinSinks
    testBaseRoot
    ;

  hmProbe = hmConfig {
    managedJson.probe = {
      settings.a = 1;
      followSymlinks = true;
      mergeKeys = [ "name" ];
    };
    managedDirectory.tree.source = pkgs.emptyDirectory;
  };

  hmActivation = hmProbe.home.activation;

  hmReconcilers = hmProbe.home.managed.reconcilers;

  # An entry moved from `home.file` to `managedJson`: until home-manager's
  # `linkGeneration` removes it, the target is still the old generation's link into
  # the store. The module's script must refuse that link rather than write through
  # it, and once the link is gone must create a regular file -- which is why the
  # activation is ordered after `linkGeneration` (`hmActivation` above).
  homeFileMigrationRun =
    let
      oldHomeFile = pkgs.writeText "old-home-file.json" ''{"a":0}'';
      reconcile = fileReconcile {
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

  # The two generations both platforms' BASE runs switch between. `first` applied
  # `plugins = [a b]`, `next` declares `[a c]`. Only BASE = first turns [a b] into
  # [a c]: BASE = next keeps b and reads the missing c as the user's deletion
  # ([a b]), and no BASE keeps b and adds c ([a b c]).
  baseGenerations =
    evaluate:
    lib.mapAttrs (_: evaluate) {
      first."my app.json".settings.plugins = [
        "a"
        "b"
      ];
      next."my app.json".settings.plugins = [
        "a"
        "c"
      ];
      emptied."my app.json" = { };
      removed = { };
    };

  # What both platforms' BASE runs check, over `activate GENERATION`, which must
  # leave its output in `out`: `$1` is the entry's target, `$2` its link.
  baseChecks = ''
    fail() { echo "$1"; cat out; exit 1; }
    expect() {
      [ "$(jq -c .plugins "$target")" = "$2" ] || fail "$1: plugins are $(jq -c .plugins "$target"), expected $2"
    }
    recorded() {
      [ "$(jq -c .plugins "$link/base")" = "$2" ] || fail "$1: BASE is $(cat "$link/base"), expected $2"
    }
    app() { echo '{"plugins": ["a", "b"], "app": 1}' > "$target"; }

    app
    activate next || fail "a first switch failed"
    expect "a first switch, with no BASE" '["a","b","c"]'
    recorded "a first switch" '["a","c"]'

    activate first || fail "a switch back failed"
    app
    activate next || fail "a switch failed"
    expect "a switch" '["a","c"]'
    recorded "a switch" '["a","c"]'

    activate first || fail "a switch back failed"
    echo 'not json' > "$target"
    ! activate next || fail "a refused target did not fail the activation"
    recorded "a failed entry" '["a","b"]'
    app
    activate next || fail "the retry failed"
    expect "the switch after a failed one" '["a","c"]'

    activate first || fail "a switch back failed"
    app
    activate emptied || fail "a switch to an emptied entry failed"
    recorded "an emptied entry" '["a","b"]'
    activate next || fail "a switch failed"
    expect "an entry declared again" '["a","c"]'
  '';

  # Home-manager's activation, each of its snippets in turn, with a stub
  # `nix-store`. A dry run changes nothing. The home directory is relative, so the
  # target lands in the build directory.
  homeBaseRun =
    let
      generations = baseGenerations (
        managedJson:
        let
          inherit
            ((hmConfig (_: {
              home = {
                homeDirectory = "home";
                inherit managedJson;
              };
            })).home
            )
            activation
            ;
        in
        pkgs.writeShellScript "home-base-activation" ''
          set -euo pipefail
          ${homeActivationContext}
          ${activation.managedBaseSweep.data}
          ${activation.managedJson.data or ""}
        ''
      );
    in
    pkgs.runCommand "config-graft-module-home-base" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${lib.concatStrings (lib.mapAttrsToList (name: script: "${name}=${script}\n") generations)}
      activate() { "''${!1}" > out 2>&1; }
      mkdir home
      target="home/my app.json"
      link='state/config-graft/base/json/my\x20app.json'
      ${baseChecks}

      activate first || fail "a switch back failed"
      app
      cp "$target" before
      calls=$(wc -l < nix-store.log)
      for generation in next removed; do
        DRY_RUN=1 activate "$generation" || fail "a dry run failed"
        recorded "a dry run" '["a","b"]'
      done
      cmp -s "$target" before || fail "a dry run changed the target"
      [ "$(wc -l < nix-store.log)" = "$calls" ] || fail "a dry run registered a garbage collector root"
      activate removed || fail "a switch without the entry failed"
      [ ! -L "$link" ] || fail "a removed entry kept its BASE"
      echo "home-manager BASE ok" > $out
    '';

  # The system script, NixOS's and nix-darwin's own. It sweeps before the entries,
  # and an entry beside a failed one records what it applied.
  systemBaseRun =
    let
      runs =
        platform: evaluate:
        let
          generations = baseGenerations (
            entries:
            (evaluate {
              managedJson = lib.mapAttrs (name: entry: entry // { target = "${platform}.json"; }) entries;
            }).environment.managed.activationScript
          );
          beside =
            (evaluate {
              managedJson = {
                "bad.json".settings.a = 1;
                "good.json".settings.a = 1;
              };
            }).environment.managed.activationScript;
        in
        ''
          ${lib.concatStrings (lib.mapAttrsToList (name: script: "${name}=${script}\n") generations)}
          target=${platform}.json
          link='gcroots/json/my\x20app.json'
          ${baseChecks}

          echo 'not json' > bad.json
          rm -f good.json
          ! ${beside} > out 2>&1 || fail "a refused target did not fail the activation"
          [ -L gcroots/json/good.json ] || fail "the entry beside a failed one was not recorded"
          [ ! -L gcroots/json/bad.json ] || fail "a failed entry was recorded"
          [ ! -L "$link" ] || fail "a removed entry kept its BASE"
          activate removed || fail "an activation with no entry failed"
          [ -z "$(find gcroots -type l)" ] || fail "an activation with no entry kept a BASE"
        '';
    in
    pkgs.runCommand "config-graft-module-system-base" { nativeBuildInputs = [ pkgs.jq ]; } ''
      activate() { "''${!1}" > out 2>&1; }
      ${runs "nixos" nixosConfig}
      ${runs "darwin" darwinConfig}
      echo "system BASE ok" > $out
    '';

  # Entries that keep their names while their targets change to files the app
  # already has. BASE says nothing about those: a key and a tree entry the app
  # holds there stay, a declared element it lacks is added, and the run after
  # prunes as usual. A file and a tree on each platform, and home-manager's domain,
  # through the stub `defaults`.
  movedTargetRun =
    let
      files =
        names:
        pkgs.runCommand "moved-tree" { } "mkdir $out; for f in ${names}; do echo same > $out/$f; done";
      generations =
        evaluate:
        lib.mapAttrs (_: evaluate) (
          let
            entries = place: settings: names: {
              managedJson.app = {
                target = "${place}.json";
                inherit settings;
              };
              managedDirectory.tree = {
                target = place;
                source = files names;
                noOwner = true;
              };
              managedPlist.domain = {
                cfprefsdDomain = "com.example.${place}";
                inherit settings;
                reconciler = old: {
                  runtimeInputs = [ stubDefaults ] ++ old.runtimeInputs;
                };
              };
            };
          in
          {
            before = entries "a" {
              plugins = [
                "x"
                "y"
              ];
              k = 1;
            } "kept gone";
            moved = entries "b" {
              plugins = [
                "x"
                "y"
              ];
            } "kept";
            after = entries "b" { plugins = [ "x" ]; } "kept";
          }
        );
      system =
        evaluate:
        generations (
          entries: (evaluate (removeAttrs entries [ "managedPlist" ])).environment.managed.activationScript
        );
      home = generations (
        entries:
        let
          inherit
            ((hmConfig (_: {
              home = entries // {
                homeDirectory = "home";
              };
            })).home
            )
            activation
            ;
        in
        pkgs.writeShellScript "moved-target-activation" ''
          set -euo pipefail
          ${homeActivationContext}
          ${activation.managedBaseSweep.data}
          ${lib.concatMapStringsSep "\n" (snippet: snippet.data) (
            lib.attrValues (removeAttrs activation [ "managedBaseSweep" ])
          )}
        ''
      );
      run =
        {
          platform,
          scripts,
          dir,
          checkMoved ? "",
        }:
        ''
          mkdir ${platform}
          cd ${platform}
          mkdir -p ${dir}/b
          ${scripts.before} > out 2>&1 || fail "${platform}: the first switch failed"
          echo '{"plugins": ["z"], "k": 1}' > ${dir}/b.json
          echo same > ${dir}/b/gone
          ${scripts.moved} > out 2>&1 || fail "${platform}: the switch to other targets failed"
          is ${dir}/b.json '{"k":1,"plugins":["z","x","y"]}'
          [ -e ${dir}/b/gone ] || fail "${platform}: a file the app has in the new tree was pruned"
          ${checkMoved}
          ${scripts.after} > out 2>&1 || fail "${platform}: the switch after failed"
          is ${dir}/b.json '{"k":1,"plugins":["z","x"]}'
          cd ..
        '';
    in
    pkgs.runCommand "config-graft-module-moved-target"
      {
        nativeBuildInputs = [
          pkgs.jq
          pkgs.libplist
        ];
      }
      ''
        fail() { echo "$1"; cat out; exit 1; }
        is() { [ "$(jq -cS . "$1")" = "$2" ] || fail "$1 is $(jq -cS . "$1"), expected $2"; }
        export STUB_DIR=$PWD/seed STUB_LOG=$PWD/log STUB_EXPORT=existing
        mkdir seed
        echo '<plist version="1.0"><dict><key>k</key><integer>1</integer><key>plugins</key><array><string>z</string></array></dict></plist>' > seed/existing.xml
        plistutil -f bin -i seed/existing.xml -o seed/existing.plist
        ${run {
          platform = "nixos";
          scripts = system nixosConfig;
          dir = ".";
        }}
        ${run {
          platform = "darwin";
          scripts = system darwinConfig;
          dir = ".";
        }}
        ${run {
          platform = "home-manager";
          scripts = home;
          dir = "home";
          checkMoved = ''
            plistutil -f json -i $STUB_DIR/imported.plist -o domain.json
            is domain.json '{"k":1,"plugins":["z","x","y"]}'
          '';
        }}
        echo "moved targets ok" > $out
      '';

  # An entry renamed to a name that differs only in case, whose links are one file
  # where file names ignore case: the switch that renames it keeps the link it just
  # recorded, so the next one prunes.
  caseRenameRun =
    let
      scriptOf =
        name: settings:
        (darwinConfig {
          managedJson.${name} = {
            target = "app.json";
            inherit settings;
          };
        }).environment.managed.activationScript;
      settings = {
        a = 1;
        b = 2;
      };
    in
    pkgs.runCommand "config-graft-module-case-rename" { nativeBuildInputs = [ pkgs.jq ]; } ''
      for script in ${scriptOf "Foo.json" settings} ${scriptOf "foo.json" settings} ${scriptOf "foo.json" { a = 1; }}; do
        "$script" > out 2>&1 || { cat out; exit 1; }
      done
      [ "$(jq -cS . app.json)" = '{"a":1}' ] \
        || { echo "the renamed entry lost its BASE: $(cat app.json)"; exit 1; }
      echo "renamed entry ok" > $out
    '';

  # nix-darwin's module, wired into activation as darwin.nix wires it.
  darwinConfig =
    managed:
    (systemSinkEval {
      inherit pkgs;
      platformSinks = darwinSinks;
      modules = [
        (import ../darwin.nix {
          self.packages.${pkgs.stdenv.hostPlatform.system}.default = package;
        })
        testBaseRoot
        { environment = managed; }
      ];
    }).config;

  # The activate script with a classic and an overlay /etc, which reconciles after
  # `etc`.
  nixosActivateScript =
    overlay:
    (realNixosConfig {
      environment.managedJson."/etc/app.json".settings.a = 1;
      system.etc.overlay.enable = lib.mkIf overlay true;
      boot.initrd.systemd.enable = lib.mkIf overlay true;
      systemd.sysusers.enable = lib.mkIf overlay true;
    }).system.activationScripts.script;

  systemActivation = managed: (systemConfig managed).environment.managed.activationScript;

  # A failing entry fails the system activation without stopping the entries after
  # it: NixOS reports the snippet and fails the switch, nix-darwin aborts at the
  # end. The script is the module's own, its domain entry's reconciler pointed at
  # the stub `defaults` through its `reconciler` option. `bad.json` sorts first and
  # holds no JSON, so config-graft refuses it; a failed cfprefsd graft counts as a
  # failure, while a skip does not.
  systemScenario = systemActivation {
    managedJson = {
      "bad.json".settings.a = 1;
      "good.json".settings.a = 1;
    };
    managedPlist."com.example.app.plist" = {
      cfprefsdDomain = "com.example.app";
      settings.a = 1;
      skipIfRunning = [ "leits.MeetingBar" ];
      reconciler = old: {
        runtimeInputs = [ stubDefaults ] ++ old.runtimeInputs;
      };
    };
  };

  failingSystemRun =
    pkgs.runCommand "config-graft-module-system-failure"
      {
        nativeBuildInputs = [ pkgs.libplist ];
      }
      ''
        export STUB_DIR=$PWD STUB_LOG=$PWD/log CONFIG_GRAFT_OSASCRIPT=${stubOsascript}
        echo false > app.leits.MeetingBar
        printf '<plist version="1.0"><dict/></plist>' > empty.xml
        plistutil -f bin -i empty.xml -o empty.plist
        printf '<plist version="1.0"><dict><key>appOwned</key><string>x</string></dict></plist>' > existing.xml
        plistutil -f bin -i existing.xml -o existing.plist
        cp ${systemScenario} activate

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
        echo true > app.leits.MeetingBar
        STUB_EXPORT=existing expect 0 "a skip while running"
        [ ! -e imported.plist ] || fail "a running app's domain was reconciled"
        echo "system failure handling ok" > $out
      '';
in
{
  inherit
    systemActivation
    hmProbe
    hmActivation
    hmReconcilers
    homeFileMigrationRun
    baseGenerations
    baseChecks
    homeBaseRun
    systemBaseRun
    movedTargetRun
    caseRenameRun
    darwinConfig
    nixosActivateScript
    systemScenario
    failingSystemRun
    ;

  cases = [
    {
      name = "home-manager runs byte-format and directory entries after linkGeneration and the sweep";
      expected = {
        managedJson = [
          "writeBoundary"
          "linkGeneration"
          "managedBaseSweep"
        ];
        managedDirectory = [
          "writeBoundary"
          "linkGeneration"
          "managedBaseSweep"
        ];
        managedBaseSweep = [
          "writeBoundary"
          "linkGeneration"
        ];
      };
      actual = lib.mapAttrs (_: activation: activation.after) hmActivation;
    }
    {
      name = "NixOS reconciles after the etc step, classic or overlay, and so with it on nixos-rebuild dry-activate";
      expected = {
        classic = true;
        overlay = true;
        dryActivate = true;
      };
      actual =
        let
          reconcilesAfter =
            overlay:
            let
              parts = splitAtEtc (nixosActivateScript overlay);
              inherit (parts) count before after;
            in
            count == 2
            && !lib.hasInfix "config-graft-activation" before
            && lib.hasInfix "config-graft-activation" after;
        in
        {
          classic = reconcilesAfter false;
          overlay = reconcilesAfter true;
          dryActivate = (nixosConfig { }).system.activationScripts.config-graft.supportsDryActivation;
        };
    }
    {
      name = "every platform activates with no entries, to forget the removed ones";
      expected = {
        home = [ "managedBaseSweep" ];
        nixos = true;
        darwin = true;
      };
      actual = {
        home = builtins.attrNames (hmConfig { }).home.activation;
        nixos = (nixosConfig { }).system.activationScripts ? config-graft;
        darwin = (darwinConfig { }).system.activationScripts ? postActivation;
      };
    }
  ];
}
