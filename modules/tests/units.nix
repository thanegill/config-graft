# NixOS entries tied to a systemd unit (`systemdService`), in activation and in
# the unit's start path.
{ t }:
let
  inherit (t)
    configGraftLib
    systemdUnitDropInsOf
    entry
    escSettings
    failedAssertions
    fileReconcile
    fileReconciler
    formatsByName
    gzipReconciler
    hmConfig
    lib
    nixosConfig
    package
    pkgs
    realNixosConfig
    systemConfig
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
        (unprunedPlistConfig { binary = true; })
        .environment.managed.reconcilers.managedPlist."/etc/app.plist".unprunedDesired;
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

  # A start-path entry whose name needs quoting in an `Exec` line.
  quotedName = ''my "servers" \ $HOME 100%.json'';

  # The drop-ins a unit gets from four start-path entries: one active, one emptied
  # (inactive) while its BASE is still on disk, one with `mergeKeys` and
  # `unprunedSettings` under `quotedName`, and a gzipped one, whose reconciler's
  # programs run in the start path too. Targets are relative, so they land in the
  # build directory.
  unitStartConfig = nixosConfig (_: {
    systemd.services.app.serviceConfig.ExecStart = "/bin/app";
    environment.managedJson = {
      "on.json" = startPathEntry;
      "off.json" = {
        systemdService = "app";
        mode = "startPath";
      };
      ${quotedName} = mergeKeyUnitEntry;
      "packed.json.gz" = startPathEntry // {
        reconciler = gzipReconciler;
      };
    };
  });

  unitStartSystemdUnitDropIns = systemdUnitDropInsOf unitStartConfig "app";

  # Runs the drop-in's `ExecStartPre=` lines with the real binary, with a
  # credentials directory built from its `LoadCredential=` lines. Each line is
  # split into its arguments by undoing what `escapeSystemdExecArgs` writes (a JSON
  # string per argument, `%` and `$` doubled), and must be exactly what escaping
  # those arguments again gives, one word each, so a lone `%` (a specifier to
  # systemd) or `$`, or two strings run together, fails here rather than in the
  # unit. Each line runs a start-path reconciler, whose phases' cases are their
  # spec's (reconciler/tests/phases/); this shows the drop-in hands it what it
  # needs, an entry name that needs quoting included, that an inactive entry gets
  # no line, and that a second start changes nothing.
  unitRun = pkgs.runCommand "config-graft-module-unit" { nativeBuildInputs = [ pkgs.jq ]; } ''
    fail() { echo "$1"; cat out; exit 1; }
    json() { jq -cS . "$1"; }
    mkdir creds
    export CREDENTIALS_DIRECTORY=$PWD/creds
    for spec in ${lib.escapeShellArgs unitStartSystemdUnitDropIns.credentials}; do
      ln -s "''${spec#*:}" "creds/''${spec%%:*}"
    done
    execStartPre() {
      local args
      mapfile -t args < <(printf '%s' "$1" | sed 's/%%/%/g; s/\$\$/$/g' | jq -r .)
      [ "$(printf '%s\n' "''${args[@]}" | jq -R . | sed 's/%/%%/g; s/\$/$$/g' | paste -sd ' ')" = "$1" ] \
        || { echo "not one escaped word per argument: $1"; return 1; }
      "''${args[@]}"
    }

    name=${lib.escapeShellArg quotedName}
    echo '{"app": 1}' > on.json
    echo '{"theme": "dark", "app": 1}' > off.json
    echo '{"theme": "dark"}' > .off.json.config-graft-base
    echo '{"my servers": [{"-id": "a", "port": 1, "app": true}]}' > "$name"
    echo '{"my servers": [{"-id": "a", "port": 1}]}' > ".$name.config-graft-base"
    echo '{"app": 1}' | gzip -n > packed.json.gz
    for line in ${lib.escapeShellArgs unitStartSystemdUnitDropIns.preStartLines}; do
      execStartPre "$line" >> out 2>&1 || fail "an ExecStartPre line failed: $line"
    done

    [ "$(json on.json)" = '{"app":1,"theme":"dark"}' ] || fail "an active entry was not merged: $(cat on.json)"
    [ "$(json off.json)" = '{"app":1,"theme":"dark"}' ] || fail "an inactive entry was merged: $(cat off.json)"
    [ "$(json "$name")" = '{"my servers":[{"-id":"a","app":true,"domain":"demo","port":2}]}' ] \
      || fail "the record was not merged by its key in both grafts: $(cat "$name")"
    [ "$(json ".$name.config-graft-base")" = '{"my servers":[{"-id":"a","port":2}]}' ] \
      || fail "BASE is not DESIRED: $(cat ".$name.config-graft-base")"
    [ "$(gzip -dc packed.json.gz | jq -cS .)" = '{"app":1,"theme":"dark"}' ] \
      || fail "the gzipped entry was not merged through its programs"

    # A second start finds nothing to change: each target keeps its bytes and
    # inode, and the run prints nothing but each entry's check.
    for file in on.json "$name" packed.json.gz; do
      cp -- "$file" "$file.first"
      stat -c %i:%Y -- "$file" > "$file.stat"
    done
    for line in ${lib.escapeShellArgs unitStartSystemdUnitDropIns.preStartLines}; do
      execStartPre "$line" >> second 2>&1 || fail "an ExecStartPre line failed on a second start: $line"
    done
    for file in on.json "$name" packed.json.gz; do
      cmp -s -- "$file" "$file.first" && [ "$(stat -c %i:%Y -- "$file")" = "$(cat -- "$file.stat")" ] \
        || fail "a second start rewrote $file"
    done
    if grep -v '^config-graft: Reconciling ' second; then
      fail "a second start reported more than its checks"
    fi
    echo "unit ExecStartPre ok" > $out
  '';

  # The system activation script with one activation-mode `systemdService` entry,
  # its systemctl a stub that prints `$FAKE_STATE` and exits `$FAKE_STATUS`, and
  # its seed (read only once it has left the start path) in the build directory.
  # NixOS's `config-graft` activation snippet as a script of its own, given the
  # generation as `$1` and the /etc/static record as `$2`: the reconcile, then the
  # seed clean, a failure in either recorded as NixOS's activation records it.
  snippetScript =
    name: config:
    pkgs.writeShellScript name ''
      systemConfig=''${1-}
      _configGraftEtcStatic=''${2-}
      _status=0
      trap '_status=1' ERR
      ${config.system.activationScripts.config-graft.text}
      exit "$_status"
    '';

  guardScript = snippetScript "guard" (
    nixosConfig (_: {
      systemd.package = pkgs.writeShellScriptBin "systemctl" ''
        [ -z "$FAKE_STATE" ] || echo "$FAKE_STATE"
        exit "$FAKE_STATUS"
      '';
      environment.managedJson."app.json" = unitEntry // {
        reconciler = _: { seed = "seeds/${appSeed}"; };
      };
    })
  );

  # The system script hands an activation-mode entry's reconciler its unit and
  # systemctl, which leaves the entry alone while the unit runs and merges it when
  # the unit is stopped; every state systemctl can report, the initrd chroot's
  # silence among them, is the file phases' spec's.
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
  # `config-graft-start-path-seed clean` then removes it. A BASE in the generation
  # is left alone. The script is `guardScript`'s, so `$FAKE_STATE` decides
  # whether the unit runs.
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
        ln -s $PWD/last-base.json last/config-graft/${appBaseLinkPath}
        echo '{"theme": "dark", "gone": 1, "app": 1}' > app.json
        activate "" 3 last || fail "the merge with BASE in the generation failed"
        [ "$(jq -cS . app.json)" = '{"app":1,"theme":"dark"}' ] || fail "the generation's BASE was not used: $(cat app.json)"
        [ -L last/config-graft/${appBaseLinkPath} ] || fail "the generation's BASE was deleted"
        echo "leftover basePath ok" > $out
      '';

  # The system activation script with one start-path entry, `app.json`, and
  # that entry's reconciler, whose `bin/activate` refreshes its seed.
  seedConfig = nixosConfig (_: {
    environment.managedJson."app.json" = startPathEntry;
  });
  seedScript = snippetScript "seed" seedConfig;
  seedReconciler = seedConfig.environment.managed.reconcilers.managedJson."app.json";

  appBaseLinkPath = "managed-json/${
    (fileReconciler {
      inherit lib pkgs;
      format = formatsByName.json;
      entry = entry { target = "app.json"; };
      option = "environment.managedJson";
      name = "app.json";
    }).baseKey
  }";

  # `app.json`'s credential, which names its seed.
  appSeed = "config-graft-json-${builtins.substring 0 16 (builtins.hashString "sha256" "app.json")}";

  # An entry entering the start path, through the activation script: the
  # previous generation's BASE, found by the BASE root chain, reaches
  # config-graft-start-path-seed as the entry's seed; with a generation that keeps
  # none, a seed of an entry outside the start path is cleaned out while the
  # entry's own is kept as it was; and the seed goes once `basePath` exists. Each
  # of those decisions, and the seed's modes, is the script's spec's
  # (config-graft-start-path-seed_spec.sh).
  seedRun = pkgs.runCommand "config-graft-module-seed" { } ''
    fail() { echo "$1"; cat out; exit 1; }
    # Its seeds go to the build directory instead of /run.
    sed "s|/run/config-graft/seeds|$PWD/seeds|g" ${seedReconciler}/bin/activate > activate-entry
    chmod +x activate-entry
    sed "s|${seedReconciler}/bin/activate|$PWD/activate-entry|g" \
      ${seedConfig.environment.managed.activationScript} > reconcile
    chmod +x reconcile
    sed -e "s|/run/config-graft/seeds|$PWD/seeds|g" \
      -e "s|${seedConfig.environment.managed.activationScript}|$PWD/reconcile|g" ${seedScript} > activate
    seed=seeds/${appSeed}
    mkdir -p last/config-graft/managed-json
    echo '{"theme": "light"}' > last-base.json
    ln -s $PWD/last-base.json last/config-graft/${appBaseLinkPath}

    echo '{"stale": 1}' > gone
    bash ./activate "" $PWD/last > out 2>&1 || fail "the activation failed"
    [ "$(cat $seed)" = '{"theme": "light"}' ] || fail "the previous generation's BASE was not seeded"

    install -m 0400 gone seeds/config-graft-json-gone
    mkdir -p empty/config-graft
    bash ./activate "" $PWD/empty > out 2>&1 || fail "the activation failed"
    [ ! -e seeds/config-graft-json-gone ] || fail "the seed of an entry outside the start path was kept"
    [ -e $seed ] || fail "clean removed a current entry's seed"
    [ "$(cat $seed)" = '{"theme": "light"}' ] || fail "a seed was replaced with no BASE to take"

    echo '{}' > .app.json.config-graft-base
    bash ./activate "" $PWD/last > out 2>&1 || fail "the activation failed"
    [ ! -e $seed ] || fail "a seed was kept once basePath existed"
    echo "start-path seed ok" > $out
  '';

  # `nixos-rebuild dry-activate`, through the `config-graft` snippet: an
  # activation entry with a leftover `basePath` and a start-path entry whose
  # seed the previous generation's BASE would refresh. Nothing in the directory
  # changes, the leftover and the generation's BASE included, and the snippet
  # says what it would run: the graft's command, the leftover's removal, the
  # seed refresh and the seed clean. What each phase prints is the phases'
  # spec's.
  dryActivateConfig = nixosConfig (_: {
    systemd.package = pkgs.writeShellScriptBin "systemctl" "exit 3";
    environment.managedJson."app.json" = unitEntry // {
      reconciler = _: { seed = "seeds/${appSeed}"; };
    };
    environment.managedJson."next.json" = startPathEntry // {
      reconciler = _: { seed = "seeds/next-seed"; };
    };
  });
  dryActivateRun =
    let
      nextBaseLinkPath =
        dryActivateConfig.environment.managed.reconcilers.managedJson."next.json".baseLinkPath;
    in
    pkgs.runCommand "config-graft-module-dry-activate" { } ''
      fail() { echo "$1"; cat out; exit 1; }
      tree() { find . -path ./out -prune -o -printf '%p %y %s %T@ %l\n' | sort; }
      mkdir -p seeds last/config-graft/managed-json
      echo '{"theme": "dark", "gone": 1}' > .app.json.config-graft-base
      echo '{"theme": "dark", "gone": 1, "app": 1}' > app.json
      echo '{"theme": "light"}' > last-base.json
      ln -s $PWD/last-base.json last/config-graft/${nextBaseLinkPath}
      : > out
      before=$(tree)
      NIXOS_ACTION=dry-activate bash ${snippetScript "dry-activate" dryActivateConfig} "" $PWD/last \
        > out 2>&1 || fail "dry-activate failed"
      [ "$(tree)" = "$before" ] || fail "dry-activate changed the directory: $(diff <(echo "$before") <(tree))"
      grep -q '^config-graft: would run config-graft json app.json /nix/store/.* ./.app.json.config-graft-base$' out \
        || fail "the graft was not reported"
      grep -qxF 'config-graft: would run rm -f -- ./.app.json.config-graft-base' out \
        || fail "the leftover's removal was not reported"
      grep -q '^config-graft: would run config-graft-start-path-seed refresh --seed seeds/next-seed ' out \
        || fail "the seed refresh was not reported"
      grep -q '^config-graft: would run /nix/store/.*/config-graft-start-path-seed clean --root /run/config-graft/seeds ' out \
        || fail "the seed clean was not reported"
      echo "dry-activate ok" > $out
    '';

  # An activation entry's `bin/reconcile` with `createIfMissing` off or on, as a
  # NixOS `systemdService` entry has it by default and every other entry has it.
  createScript =
    createIfMissing:
    "${
      (nixosConfig (_: {
        environment.managedJson."app.json" = {
          inherit createIfMissing;
          settings.theme = "dark";
        };
      })).environment.managed.reconcilers.managedJson."app.json"
    }/bin/reconcile";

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
    mergeKeyUnitEntry
    quotedName
    unitStartConfig
    unitStartSystemdUnitDropIns
    unitRun
    guardScript
    guardRun
    leftoverRun
    seedScript
    appBaseLinkPath
    appSeed
    seedRun
    dryActivateConfig
    dryActivateRun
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
        preStarts = 2;
        credentials = [
          "config-graft-json-${
            builtins.substring 0 16 (builtins.hashString "sha256" "/srv/b.json")
          }:/run/secrets/b.json"
        ];
        # Each entry's reconciler, which holds a's DESIRED; b's runtime DESIRED
        # is not watched.
        triggers = 2;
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
          systemdUnitDropIns = systemdUnitDropInsOf config "app";
        in
        {
          seeds = config.system.activationScripts ? config-graft;
          basePaths = config.system.systemBuilderCommands;
          inherit (systemdUnitDropIns) preStarts triggers sortsAfterOverrides;
          seedCredentials = builtins.length (
            builtins.filter (lib.hasInfix "-seed:/run/config-graft/seeds/config-graft-json-") systemdUnitDropIns.credentials
          );
          seedFallbacks = builtins.length (
            builtins.filter (lib.hasSuffix "-seed:none") systemdUnitDropIns.seedFallbacks
          );
          credentials = builtins.filter (lib.hasInfix "/run/secrets") systemdUnitDropIns.credentials;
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
          systemdUnitDropIns = systemdUnitDropInsOf config "app";
        in
        {
          baseInGeneration = lib.hasInfix "srv-a.json" config.system.systemBuilderCommands;
          inherit (systemdUnitDropIns) preStarts triggers;
          credentials = builtins.length systemdUnitDropIns.credentials;
        };
    }
    {
      # Each mode runs two grafts with `unprunedSettings`; both must get the flag.
      # Both graft phases pass `configGraftArgs` (their spec pins that).
      name = "a unit entry passes `mergeKeys` to both grafts, in either mode";
      expected = {
        activation = [ "--merge-key=my servers=-id" ];
        startPath = [ "--merge-key=my servers=-id" ];
      };
      actual =
        let
          reconcilerIn =
            mode:
            (unitConfig {
              "/srv/a.json" = mergeKeyUnitEntry // {
                inherit mode;
              };
            }).environment.managed.reconcilers.managedJson."/srv/a.json";
        in
        {
          activation = (reconcilerIn "activation").configGraftArgs;
          startPath = (reconcilerIn "startPath").configGraftArgs;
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
          triggers = 1;
        };
        activation = {
          baseInGeneration = true;
          triggers = 1;
        };
        withoutUnit = true;
      };
      actual =
        let
          unpruned = {
            systemdService = "app";
            unprunedSettings.providers.p1.domain = "demo";
          };
          startPath = systemdUnitDropInsOf (unitConfig {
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
            inherit (systemdUnitDropInsOf activation "app") triggers;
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
        mergeInSystemdUnitDropIn = true;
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
          mergeInSystemdUnitDropIn = builtins.any (lib.hasInfix "-reconcile") (systemdUnitDropInsOf config "ma")
          .preStartLines;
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
      # nixos.nix's `overlappingKeys`, through the assertion that reads it.
      name = "overlappingKeys descends into shared attribute sets only";
      expected = true;
      actual = builtins.any (lib.hasInfix "sets a.b, c in both") (
        failedAssertions (unitConfig {
          "/srv/a.json" = {
            systemdService = "app";
            settings = {
              a = {
                b = 1;
                x = 1;
              };
              c = [ 1 ];
              d = 1;
            };
            unprunedSettings = {
              a = {
                b = 2;
                y = 1;
              };
              c = {
                z = 1;
              };
            };
          };
        })
      );
    }
  ];
}
