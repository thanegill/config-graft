# Where each platform runs the entries and takes BASE from: home-manager's
# ordering and BASE tree, NixOS's /etc/static and boot, and a failing entry.
{ t }:
let
  inherit (t)
    fileReconcile
    entry
    hmConfig
    lib
    nixosConfig
    package
    pkgs
    realNixosConfig
    splitAtEtc
    stubDefaults
    stubPgrep
    systemConfig
    systemSinkEval
    darwinSinks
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
  # which the BASE path carries escaped. The home directory is relative, so the
  # target lands in the build directory.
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
        (hmConfig (_: {
          home = {
            homeDirectory = "home";
            managedJson."my app.json".settings.a = 1;
          };
        })).home.activation.managedJson.data;
    in
    pkgs.runCommand "config-graft-module-home-base" { nativeBuildInputs = [ pkgs.jq ]; } ''
      cp ${pkgs.writeText "home-base-activation" activation} activation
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

  # Which BASE a NixOS activation reads, with every root it can come from faked in
  # the build directory: /etc/static (as the capture snippet records it before
  # `etc`), /run/current-system and the system profile. The target is relative,
  # so it lands there too. Generation `last` was the
  # last activated and wrote `plugins = [a b]`; generation `next`, the one being
  # activated, declares `[a c]`. Only BASE = last turns [a b] into [a c]: BASE =
  # next keeps b and reads the missing c as the user's deletion ([a b]), and no
  # BASE keeps b and adds c ([a b c]).
  bootGeneration = plugins: nixosConfig { managedJson."app.json".settings.plugins = plugins; };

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
        -e "s|/nix/var/nix/profiles/system|$PWD/profile|g" ${script} > reconcile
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

  systemActivation = managed: (systemConfig managed).environment.managed.activationScript;

  # A failing entry fails the system activation without stopping the entries after
  # it: NixOS reports the snippet and fails the switch, nix-darwin aborts at the
  # end. The script is the module's own, its domain entry's reconciler pointed at
  # the stub `pgrep` and `defaults` through its `reconciler` option. `bad.json`
  # sorts first and holds no JSON, so config-graft refuses it; a failed cfprefsd
  # graft counts as a failure, while a skip and an empty pgrep probe do not.
  systemScenario = systemActivation {
    managedJson = {
      "bad.json".settings.a = 1;
      "good.json".settings.a = 1;
    };
    managedPlist."com.example.app.plist" = {
      cfprefsdDomain = "com.example.app";
      settings.a = 1;
      whileRunning.skip = [ "MeetingBar" ];
      reconciler = old: {
        runtimeInputs = [
          stubPgrep
          stubDefaults
        ]
        ++ old.runtimeInputs;
      };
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
        STUB_FIRST=0 STUB_EXPORT=existing expect 0 "a skip while running"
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
    homeBaseRun
    bootGeneration
    bootLast
    bootNext
    bootBaseRun
    nixosActivateScript
    systemScenario
    failingSystemRun
    ;

  cases = [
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
              reconciledAfter = lib.hasInfix "\"$systemConfig\" \"\${_configGraftEtcStatic-}\"" parts.after;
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
      # NixOS activates with no entries too, to clean out the seeds of entries that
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
        darwinActivates =
          (systemSinkEval {
            inherit pkgs;
            platformSinks = darwinSinks;
            modules = [
              (import ../darwin.nix {
                self.packages.${pkgs.stdenv.hostPlatform.system}.default = package;
              })
            ];
          }).config.system.activationScripts ? postActivation;
      };
    }
  ];
}
