# NixOS entries tied to a systemd unit (`systemdService`), in activation and in
# the unit's start path.
{ t }:
let
  inherit (t)
    configGraftLib
    dropinOf
    entry
    escSettings
    failedAssertions
    fileReconcile
    formatsByName
    hmConfig
    lib
    nixosConfig
    package
    pkgs
    realNixosConfig
    systemConfig
    systemModuleConfig
    unitReconcile
    ;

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
  # directory. Covers what the VM test (vm-units.nix) cannot isolate as cheaply:
  # BASE untouched by a failed merge, and an empty target left alone.
  unitScript =
    createIfMissing:
    unitReconcile {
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

  mergeKeyUnitScript = unitReconcile {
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
  unitRemovingScript = unitReconcile {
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
        import ../lib/system.nix {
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

  # The system script hands an activation-mode entry's unit and its systemctl to
  # config-graft-activate-file, which leaves the entry alone while the unit runs
  # and merges it when the unit is stopped; every state systemctl can report,
  # the initrd chroot's silence among them, is its spec's.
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
    expect inactive 3 "$merged"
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
        import ../lib/system.nix {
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
      ${fileReconcile {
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
        grep -q "Leaving app.json alone: it does not exist yet" out || fail "a missing target was skipped silently"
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
in
{
  inherit
    unprunedPlistConfig
    unprunedBinaryRun
    unitConfig
    unitEntry
    startPathEntry
    unitScript
    mergeKeyUnitEntry
    mergeKeyUnitScript
    unitRemovingScript
    unitStartConfig
    unitStartDropin
    unitRun
    guardScript
    guardRun
    leftoverRun
    seedScript
    appBaseRel
    appSeed
    seedRun
    createScript
    createRuns
    ;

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
      # In activation, config-graft-activate-file hands the flags it is given to
      # both of its grafts (its spec pins that); the start path still has two.
      name = "a unit entry passes `mergeKeys` to both grafts, in either mode";
      expected = {
        activation = 1;
        startPath = 2;
      };
      actual =
        let
          flags = text: builtins.length (lib.splitString "--merge-key='my servers=-id'" text) - 1;
          activation =
            (systemModuleConfig
              (
                { config, ... }:
                import ../lib/system.nix {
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
        configGraftLib.overlappingKeys lib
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
  ];
}
