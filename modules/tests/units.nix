# NixOS entries tied to a systemd unit (`systemdService`), in activation and in
# the unit's start path.
{ t }:
let
  inherit (t)
    configGraftLib
    systemdUnitDropInsOf
    entry
    failedAssertions
    fileReconcile
    fileReconciler
    formatsByName
    gzipPrograms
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

  # The system activation script's text.
  activationText = config: config.environment.managed.activationScript.text;

  unitEntry = {
    systemdService = "app";
    settings.theme = "dark";
  };

  startPathEntry = unitEntry // {
    mode = "startPath";
  };

  runtimeEntry = {
    systemdService = "app";
    mode = "startPath";
    source = "/run/secrets/runtime.json";
  };

  mergeKeyUnitEntry = startPathEntry // {
    mergeKeys = [ "my servers=-id" ];
    settings."my servers" = [
      {
        "-id" = "a";
        port = 2;
      }
    ];
  };

  # A start-path entry whose name needs quoting in an `Exec` line.
  quotedName = ''my "servers" \ $HOME 100%.json'';

  # The drop-ins a unit gets from five start-path entries: one active, one emptied
  # (inactive) while its BASE is still on disk, one with `mergeKeys`
  # under `quotedName`, a gzipped one, whose `decode` and `encode` run in the start
  # path too, and one whose source is outside the store. Targets are relative, so
  # they land in the build directory.
  unitStartConfig = nixosConfig (_: {
    systemd.services.app.serviceConfig.ExecStart = "/bin/app";
    environment.managedJson = {
      "on.json" = startPathEntry;
      "off.json" = {
        systemdService = "app";
        mode = "startPath";
      };
      ${quotedName} = mergeKeyUnitEntry;
      "packed.json.gz" = startPathEntry // gzipPrograms;
      "runtime.json" = runtimeEntry;
    };
  });

  unitStartSystemdUnitDropIns = systemdUnitDropInsOf unitStartConfig "app";

  # Shell that defines `start`, which runs a drop-in's `ExecStartPre=` lines
  # (its arguments) as a unit's start does, stopping at the first that fails, the
  # root step's `+` aside, with their output in `out`; and `credentials`, which
  # makes a credentials directory from its `LoadCredential=` values. Each line is
  # split into its arguments by undoing what `escapeSystemdExecArgs` writes (a JSON
  # string per argument, `%` and `$` doubled), and must be exactly what escaping
  # those arguments again gives, one word each, so a lone `%` (a specifier to
  # systemd) or `$`, or two strings run together, fails here rather than in the
  # unit.
  startUnit = ''
    credentials() {
      local spec
      export CREDENTIALS_DIRECTORY=$PWD/creds
      mkdir -p creds
      for spec; do
        ln -sfn "''${spec#*:}" "creds/''${spec%%:*}"
      done
    }
    execStartPre() {
      local args line=''${1#+}
      mapfile -t args < <(printf '%s' "$line" | sed 's/%%/%/g; s/\$\$/$/g' | jq -r .)
      [ "$(printf '%s\n' "''${args[@]}" | jq -R . | sed 's/%/%%/g; s/\$/$$/g' | paste -sd ' ')" = "$line" ] \
        || { echo "not one escaped word per argument: $line"; return 1; }
      "''${args[@]}"
    }
    start() {
      local line
      : > out
      for line; do
        execStartPre "$line" >> out 2>&1 || return
      done
    }
  '';

  # A unit's start with the real binary. Each merge runs a start-path reconciler,
  # whose phases' cases are their spec's (reconciler/tests/phases/); this shows
  # the drop-in hands it what it needs, an entry name that needs quoting included,
  # that an inactive entry gets no line, that the step after each merge records
  # what it applied and only that, that a source outside the store keeps its BASE
  # at `basePath`, which its link says, and that a second start changes nothing.
  unitRun = pkgs.runCommand "config-graft-module-unit" { nativeBuildInputs = [ pkgs.jq ]; } ''
    fail() { echo "$1"; cat out; exit 1; }
    json() { jq -cS . "$1"; }
    ${startUnit}
    credentials ${lib.escapeShellArgs unitStartSystemdUnitDropIns.credentials}
    echo '{"theme": "runtime"}' > runtime-source.json
    ln -sfn "$PWD/runtime-source.json" creds/${credentialOf "runtime.json"}
    lines=(${lib.escapeShellArgs unitStartSystemdUnitDropIns.preStartLines})

    name=${lib.escapeShellArg quotedName}
    echo '{"app": 1}' > on.json
    echo '{"theme": "dark", "app": 1}' > off.json
    echo '{"my servers": [{"-id": "a", "port": 1, "app": true}]}' > "$name"
    echo '{"app": 1}' | gzip -n > packed.json.gz
    echo '{"app": 1}' > runtime.json
    start "''${lines[@]}" || fail "an ExecStartPre line failed"

    [ "$(json on.json)" = '{"app":1,"theme":"dark"}' ] || fail "an active entry was not merged: $(cat on.json)"
    [ "$(json off.json)" = '{"app":1,"theme":"dark"}' ] || fail "an inactive entry was merged: $(cat off.json)"
    [ "$(json "$name")" = '{"my servers":[{"-id":"a","app":true,"port":2}]}' ] \
      || fail "the record was not merged by its key: $(cat "$name")"
    [ "$(json "$(readlink 'gcroots/json/${baseKeyOf quotedName}')/base")" = '{"my servers":[{"-id":"a","port":2}]}' ] \
      || fail "BASE is not DESIRED: $(ls -lR gcroots)"
    [ "$(json runtime.json)" = '{"app":1,"theme":"runtime"}' ] || fail "a runtime source was not merged: $(cat runtime.json)"
    cmp -s .runtime.json.config-graft-base runtime-source.json || fail "a runtime source's BASE is not at basePath"
    [ "$(ls gcroots/json/runtime.json/)" = target ] || fail "a source outside the store was linked: $(ls -lR gcroots)"
    [ "$(find . -name '.*.config-graft-*')" = ./.runtime.json.config-graft-base ] \
      || fail "a merge left another file behind: $(find . -name '.*.config-graft-*')"
    [ "$(gzip -dc packed.json.gz | jq -cS .)" = '{"app":1,"theme":"dark"}' ] \
      || fail "the gzipped entry was not merged through its programs"

    # A second start finds nothing to change: each target keeps its bytes and
    # inode, and the run prints nothing but each entry's check.
    for file in on.json "$name" packed.json.gz; do
      cp -- "$file" "$file.first"
      stat -c %i:%Y -- "$file" > "$file.stat"
    done
    start "''${lines[@]}" || fail "an ExecStartPre line failed on a second start"
    for file in on.json "$name" packed.json.gz; do
      cmp -s -- "$file" "$file.first" && [ "$(stat -c %i:%Y -- "$file")" = "$(cat -- "$file.stat")" ] \
        || fail "a second start rewrote $file"
    done
    if grep -v '^config-graft: Reconciling ' out; then
      fail "a second start reported more than its checks"
    fi

    rm -r gcroots
    rm on.json
    start "''${lines[@]}" || fail "a start with a missing target failed"
    [ ! -e gcroots/json/on.json ] || fail "a merge that skipped itself was recorded"
    [ -e gcroots/json/packed.json.gz ] || fail "a merge was not recorded"
    echo 'not json' > on.json
    ! start "''${lines[@]}" || fail "a refused target did not fail the start"
    [ ! -e gcroots/json/on.json ] || fail "a failed merge was recorded"
    echo "unit ExecStartPre ok" > $out
  '';

  # The credential of the JSON entry `name`, and its BASE link's name.
  credentialOf =
    name: "config-graft-json-${builtins.substring 0 16 (builtins.hashString "sha256" name)}";
  baseKeyOf =
    name:
    (fileReconciler {
      inherit lib pkgs name;
      format = formatsByName.json;
      entry = entry { target = "app.json"; };
      option = "environment.managedJson";
    }).baseKey;

  # NixOS's `config-graft` activation snippet as a script of its own, a failure
  # in it recorded as NixOS's activation records it.
  snippetScript =
    name: config:
    pkgs.writeShellScript name ''
      _status=0
      trap '_status=1' ERR
      ${config.system.activationScripts.config-graft.text}
      exit "$_status"
    '';

  # The snippet with one activation-mode `systemdService` entry, `entry`, its
  # systemctl a stub that prints `$FAKE_STATE` and exits `$FAKE_STATUS`.
  guardScript =
    entry:
    snippetScript "guard" (
      nixosConfig (_: {
        systemd.package = pkgs.writeShellScriptBin "systemctl" ''
          [ -z "$FAKE_STATE" ] || echo "$FAKE_STATE"
          exit "$FAKE_STATUS"
        '';
        environment.managedJson."app.json" = entry;
      })
    );

  # The system script hands an activation-mode entry's reconciler its unit and
  # systemctl, which leaves the entry alone while the unit runs and merges it when
  # the unit is stopped; every state systemctl can report, the initrd chroot's
  # silence among them, is the file phases' spec's. A changed entry that fails
  # while its unit is stopped is reported at the switches that find the unit
  # running again, until one applies it.
  guardRun = pkgs.runCommand "config-graft-module-unit-guard" { nativeBuildInputs = [ pkgs.jq ]; } ''
    fail() { echo "$1"; cat out; exit 1; }
    expect() {
      echo '{"app": 1}' > app.json
      FAKE_STATE=$1 FAKE_STATUS=$2 ${guardScript unitEntry} > out 2>&1 || fail "state '$1': the activation failed"
      [ "$(jq -cS . app.json)" = "$3" ] || fail "state '$1' (exit $2): got $(cat app.json)"
    }
    left='{"app":1}'
    merged='{"app":1,"theme":"dark"}'
    expect active 0 "$left"
    grep -q "Leaving app.json alone: app is running" out || fail "a running unit was skipped silently"
    [ -z "$(find gcroots -type l)" ] || fail "a skipped entry was recorded"
    expect inactive 3 "$merged"
    expect active 0 "$left"
    grep -q "and this entry did not change" out || fail "an applied entry was reported as not applied"

    changed() {
      FAKE_STATE=$1 FAKE_STATUS=$2 ${
        guardScript (unitEntry // { settings.theme = "light"; })
      } > out 2>&1
    }
    echo 'not json' > app.json
    ! changed inactive 3 || fail "a refused target did not fail the activation"
    echo '{"app": 1}' > app.json
    changed active 0 || fail "an entry not applied failed the activation"
    grep -q "app is running, so this entry is still not applied" out || fail "an entry not applied went unreported"
    changed inactive 3 || fail "the merge failed"
    changed active 0 || fail "an applied entry failed the activation"
    grep -q "and this entry did not change" out || fail "an entry applied since was reported as not applied"

    # A change BASE does not show: only the entry's flags.
    flagged() {
      FAKE_STATE=$1 FAKE_STATUS=$2 ${
        guardScript (
          unitEntry
          // {
            settings.theme = "light";
            args = [
              "--indent"
              "4"
            ];
          }
        )
      } > out 2>&1
    }
    echo 'not json' > app.json
    ! flagged inactive 3 || fail "a refused target did not fail the activation"
    echo '{"app": 1}' > app.json
    flagged active 0 || fail "an entry whose flags are not applied failed the activation"
    grep -q "app is running, so this entry is still not applied" out || fail "flags not applied went unreported"
    flagged inactive 3 || fail "the merge with other flags failed"
    flagged active 0 || fail "an entry applied with other flags failed the activation"
    grep -q "and this entry did not change" out || fail "applied flags were reported as not applied"
    echo "unit activation guard ok" > $out
  '';

  # An entry entering its unit's start path: the activation keeps the link that
  # activation mode recorded, though it no longer reconciles the entry, and the
  # start takes it as BASE and replaces it.
  enterRun =
    let
      configOf =
        entry:
        nixosConfig (_: {
          systemd.services.app.serviceConfig.ExecStart = "/bin/app";
          systemd.package = pkgs.writeShellScriptBin "systemctl" "exit 3";
          environment.managedJson."app.json" = entry;
        });
      inActivation = configOf (
        unitEntry
        // {
          createIfMissing = true;
          settings.gone = 1;
        }
      );
      inStartPath = configOf startPathEntry;
      dropIns = systemdUnitDropInsOf inStartPath "app";
    in
    pkgs.runCommand "config-graft-module-enter-start-path" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${startUnit}
      fail() { echo "$1"; cat out; exit 1; }
      ${snippetScript "in-activation" inActivation} > out 2>&1 || fail "the activation failed"
      ${snippetScript "in-start-path" inStartPath} > out 2>&1 || fail "the second activation failed"
      [ "$(jq -cS . app.json)" = '{"gone":1}' ] || fail "activation merged a start-path entry: $(cat app.json)"
      [ -L gcroots/json/app.json ] || fail "activation removed a start-path entry's BASE"
      credentials ${lib.escapeShellArgs dropIns.credentials}
      start ${lib.escapeShellArgs dropIns.preStartLines} || fail "the start failed"
      [ "$(jq -cS . app.json)" = '{"theme":"dark"}' ] || fail "the link was not BASE: $(cat app.json)"
      [ "$(jq -cS . gcroots/json/app.json/base)" = '{"theme":"dark"}' ] || fail "the start was not recorded"
      echo "entering the start path ok" > $out
    '';

  # An entry with a source outside the store given another target, where the app
  # already has a file: `basePath` is the new target's own, so nothing
  # the app holds there is pruned, and the next start prunes as usual. Moved back,
  # it starts fresh again, though its first `basePath` is still there.
  movedBasePathRun =
    let
      dropInsOf =
        target:
        systemdUnitDropInsOf (unitConfig {
          app = runtimeEntry // {
            inherit target;
          };
        }) "app";
      startScript =
        dropIns: ''start ${lib.escapeShellArgs dropIns.preStartLines} || fail "a start failed"'';
    in
    pkgs.runCommand "config-graft-module-moved-base-path" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${startUnit}
      fail() { echo "$1"; cat out; exit 1; }
      holds() { [ "$(jq -cS . "$1")" = "$2" ] || fail "$1 is $(cat "$1"), expected $2"; }
      export CREDENTIALS_DIRECTORY=$PWD/creds
      mkdir creds
      ln -s "$PWD/source.json" creds/${credentialOf "app"}
      echo '{"theme": "dark", "k": 1}' > source.json
      echo '{"app": 1}' > a.json
      ${startScript (dropInsOf "a.json")}
      echo '{"theme": "dark"}' > source.json
      echo '{"k": 1}' > b.json
      ${startScript (dropInsOf "b.json")}
      holds b.json '{"k":1,"theme":"dark"}'
      echo '{"a": 1}' > source.json
      ${startScript (dropInsOf "b.json")}
      holds b.json '{"a":1,"k":1}'
      ${startScript (dropInsOf "a.json")}
      holds a.json '{"a":1,"app":1,"k":1,"theme":"dark"}'
      echo "a moved basePath ok" > $out
    '';

  # An entry whose DESIRED moves out of the store and back, twice, over whole
  # switches (an activation, then the unit's start), its settings merged in either
  # mode: at each move a merge that fails, then one that applies. Each merge's
  # BASE is what the last one that applied recorded, or none after a source
  # outside the store, and never one left from before: the app holds a key that a
  # stale BASE would prune.
  seriesRuns = lib.genAttrs [ "activation" "startPath" ] (
    mode:
    let
      runtime."app.json" = runtimeEntry;
      settings = settings: {
        "app.json" = {
          systemdService = "app";
          inherit mode settings;
        };
      };
      # Shell that switches to a configuration with the entries `managedJson`.
      switchTo =
        managedJson:
        let
          config = nixosConfig (_: {
            systemd.services.app.serviceConfig.ExecStart = "/bin/app";
            systemd.package = pkgs.writeShellScriptBin "systemctl" "exit 3";
            environment = { inherit managedJson; };
          });
          dropIns = systemdUnitDropInsOf config "app";
        in
        pkgs.writeText "switch.sh" ''
          ${snippetScript "activate" config} > activation.log 2>&1 || return
          credentials ${lib.escapeShellArgs dropIns.credentials}
          if [ -L creds/${credentialOf "app.json"} ] && [ ! -e creds/${credentialOf "app.json"} ]; then
            ln -sfn "$PWD/source.json" creds/${credentialOf "app.json"}
          fi
          start ${lib.escapeShellArgs dropIns.preStartLines}
        '';
    in
    pkgs.runCommand "config-graft-module-runtime-series-${mode}" { nativeBuildInputs = [ pkgs.jq ]; } ''
      ${startUnit}
      fail() { echo "$1"; cat activation.log out; exit 1; }
      switch() { . "$1"; }
      holds() {
        [ "$(jq -cS . app.json)" = "$1" ] || fail "$2: app.json is $(cat app.json), expected $1"
      }
      # The app adds the members `$1` to its file.
      app_adds() { jq -c ". + $1" app.json > new.json && mv new.json app.json; }
      # Switches to `$1` over a file the merge refuses, then over the app's own.
      move() {
        cp app.json kept.json
        echo 'not json' > app.json
        before=$(readlink gcroots/json/app.json; cat .app.json.config-graft-base 2>/dev/null) || true
        ! switch "$1" || fail "a refused target did not fail the switch"
        [ "$(readlink gcroots/json/app.json; cat .app.json.config-graft-base 2>/dev/null)" = "$before" ] \
          || fail "a failed merge changed BASE"
        mv kept.json app.json
        switch "$1" || fail "a switch failed"
      }

      echo '{"app": 1}' > app.json
      move ${
        switchTo (settings {
          first = 1;
        })
      }
      holds '{"app":1,"first":1}' "settings"

      echo '{"second": 1}' > source.json
      move ${switchTo runtime}
      holds '{"app":1,"second":1}' "to a runtime source, whose BASE is the link"
      app_adds '{"first": 1}'
      switch ${switchTo runtime} || fail "a second start failed"
      holds '{"app":1,"first":1,"second":1}' "a second start, whose BASE is basePath"

      move ${
        switchTo (settings {
          third = 1;
        })
      }
      holds '{"app":1,"first":1,"second":1,"third":1}' "to settings again, with no BASE"
      switch ${
        switchTo (settings {
          third = 1;
        })
      } || fail "a second switch failed"
      holds '{"app":1,"first":1,"second":1,"third":1}' "a second switch, whose BASE is the link"

      echo '{"fourth": 1}' > source.json
      move ${switchTo runtime}
      holds '{"app":1,"first":1,"fourth":1,"second":1}' "to a runtime source again, whose BASE is the link, not the old basePath"

      # Forgotten, then declared again: its old `basePath` is no BASE.
      switch ${switchTo { "other.json" = startPathEntry; }} || fail "a switch without the entry failed"
      echo '{"fifth": 1}' > source.json
      move ${switchTo runtime}
      holds '{"app":1,"fifth":1,"first":1,"fourth":1,"second":1}' "declared again, with no BASE"
      echo '{}' > source.json
      switch ${switchTo runtime} || fail "a last start failed"
      holds '{"app":1,"first":1,"fourth":1,"second":1}' "a key dropped from a runtime source"
      echo "runtime series ok" > $out
    ''
  );

  # `nixos-rebuild dry-activate`, through the `config-graft` snippet: an
  # activation entry, a start-path entry, and the link of a removed one. Nothing in the directory changes, and the snippet says what
  # it would run. What each phase prints is the phases' spec's.
  dryActivateRun =
    let
      dryActivate = snippetScript "dry-activate" (
        nixosConfig (_: {
          systemd.package = pkgs.writeShellScriptBin "systemctl" "exit 3";
          environment.managedJson."app.json" = unitEntry;
          environment.managedJson."next.json" = startPathEntry;
        })
      );
    in
    pkgs.runCommand "config-graft-module-dry-activate" { } ''
      fail() { echo "$1"; cat out; exit 1; }
      tree() { find . -path ./out -prune -o -printf '%p %y %s %T@ %l\n' | sort; }
      mkdir -p gcroots/json
      ln -s /nowhere gcroots/json/removed.json
      echo '{"app": 1}' > app.json
      : > out
      before=$(tree)
      NIXOS_ACTION=dry-activate ${dryActivate} > out 2>&1 || fail "dry-activate failed"
      [ "$(tree)" = "$before" ] || fail "dry-activate changed the directory: $(diff <(echo "$before") <(tree))"
      grep -q '^config-graft: would run config-graft json app.json /nix/store/[^ ]* $' out \
        || fail "the graft was not reported"
      grep -q '^config-graft: would run config-graft-base record --link gcroots/json/app.json --base /nix/store/' out \
        || fail "the record was not reported"
      grep -qxF 'config-graft: would remove gcroots/json/removed.json, the BASE of an entry no longer declared' out \
        || fail "the removed entry's link was not reported"
      rm gcroots/json/removed.json
      NIXOS_ACTION=dry-activate ${dryActivate} > out 2>&1 || fail "a second dry-activate failed"
      ! grep -q 'would remove\|sweep' out || fail "a sweep with nothing to remove was reported"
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
    snippetScript
    credentialOf
    unitConfig
    activationText
    unitEntry
    startPathEntry
    mergeKeyUnitEntry
    quotedName
    unitStartConfig
    unitStartSystemdUnitDropIns
    startUnit
    unitRun
    guardScript
    guardRun
    enterRun
    seriesRuns
    movedBasePathRun
    dryActivateRun
    createScript
    createRuns
    ;

  cases = [
    {
      # The program and the step that records it, one for a source outside the
      # store included. Nothing goes into the unit itself.
      name = "a start-path entry is merged and recorded in its unit's start path, not in activation";
      expected = {
        inActivation = false;
        keepsBase = true;
        merges = 2;
        records = 2;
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
          inActivation = lib.hasInfix "/bin/reconcile" (activationText config);
          keepsBase = lib.hasInfix "--keep json/srv-a.json --keep json/srv-b.json" (activationText config);
          inherit (systemdUnitDropIns) triggers sortsAfterOverrides;
          merges = builtins.length (
            builtins.filter (line: !lib.hasPrefix "+" line) systemdUnitDropIns.preStartLines
          );
          records = builtins.length (builtins.filter (lib.hasPrefix "+") systemdUnitDropIns.preStartLines);
          credentials = builtins.filter (lib.hasInfix "/run/secrets") systemdUnitDropIns.credentials;
          serviceUntouched = builtins.attrNames config.systemd.services.app.serviceConfig;
        };
    }
    {
      name = "an activation-mode unit entry is reconciled in activation, and restarts its unit";
      expected = {
        inActivation = true;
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
          inActivation = lib.hasInfix "/bin/reconcile gcroots/json/srv-a.json" (activationText config);
          inherit (systemdUnitDropIns) preStarts triggers;
          credentials = builtins.length systemdUnitDropIns.credentials;
        };
    }
    {
      # What the reconciler hashes is `triggerRun`'s (reconciler/tests/). This is
      # what the module hands it: the entry as written, never what it builds.
      name = "an activation-mode unit entry restarts its unit when what it says changes";
      expected = {
        merged = false;
        generator = false;
        package = false;
        unsetHooks = false;
        settings = true;
        decode = true;
        encode = true;
        preGraft = true;
        postGraft = true;
        onChangePhase = true;
        args = true;
        phase = true;
        handedOver = true;
        keptValue = true;
        source = true;
        builtSource = true;
      };
      actual =
        let
          triggerOf =
            entry:
            map (reconciler: reconciler.systemdUnitDropIn.text)
              (unitConfig {
                "/srv/a.json" = entry // {
                  systemdService = "app";
                };
              }).systemd.packages;
          restarts = before: after: triggerOf before != triggerOf after;
          written.settings = {
            a = 1;
            b.c = [ 2 ];
          };
          keptAs = value: {
            settings.a = {
              _keep = true;
              inherit value;
            };
          };
          json = pkgs.formats.json { };
        in
        {
          merged = restarts written {
            settings = lib.mkMerge [
              { b.c = [ 2 ]; }
              { a = 1; }
            ];
          };
          generator = restarts written (
            written
            // {
              format = json // {
                generate = name: value: pkgs.writeText name (builtins.toJSON value + "\n");
              };
            }
          );
          package = restarts written (written // { package = pkgs.hello; });
          unsetHooks = restarts written (
            written
            // {
              decode = null;
              encode = null;
              reconciler = _: {
                preGraft = "";
                postGraft = "";
                onChangePhase = "";
              };
            }
          );
          settings = restarts written { settings.a = 1; };
          decode = restarts (written // { inherit (gzipPrograms) encode; }) (written // gzipPrograms);
          encode = restarts (written // gzipPrograms) (
            written // gzipPrograms // { encode = gzipPrograms.encode + " # -9"; }
          );
          preGraft = restarts written (written // { reconciler = _: { preGraft = "info merging"; }; });
          postGraft = restarts written (written // { reconciler = _: { postGraft = "info merged"; }; });
          onChangePhase = restarts written (
            written // { reconciler = _: { onChangePhase = "info changed"; }; }
          );
          args = restarts written (written // { args = [ "--indent=4" ]; });
          phase = restarts written (
            written // { reconciler = old: { graftPhase = old.graftPhase + "info merged"; }; }
          );
          handedOver = restarts written {
            settings = written.settings // {
              a._keep = true;
            };
          };
          keptValue = restarts (keptAs 1) (keptAs 2);
          source = restarts written { source = ./units.nix; };
          # A `source` built by a derivation counts by its store path.
          builtSource = restarts { source = json.generate "a.json" written.settings; } {
            source = json.generate "b.json" written.settings;
          };
        };
    }
    {
      # The graft phase passes `configGraftArgs` (its spec pins that).
      name = "a unit entry passes `mergeKeys` to its graft, in either mode";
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
          activation = lib.hasInfix "/bin/reconcile gcroots/json/etc-b.json" (activationText config);
          unitInActivation = lib.hasInfix "/bin/reconcile gcroots/json/srv-a.json" (activationText config);
        };
    }
    {
      name = "unit entries' assertions";
      expected = {
        accepted = [ ];
        runtimeSource = true;
        runtimeSourceWithoutUnit = true;
        startPathWithoutUnit = true;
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
        dynamicUserInstance = true;
        hidingInstance = true;
        stateDirectory = true;
        otherStateDirectory = true;
        privateStateDirectory = true;
        runtimeDirectory = true;
        cacheDirectory = true;
        logsDirectory = true;
        besideStateDirectory = false;
        startPathInStateDirectory = false;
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
          # The same for entries of an instance, whose template `app@` alone is
          # defined.
          failsInstance =
            template: entries: needle:
            builtins.any (lib.hasInfix needle) (
              failedAssertions (
                nixosConfig (_: {
                  systemd.services."app@" = lib.recursiveUpdate { serviceConfig.ExecStart = "/bin/app"; } template;
                  environment.managed.baseRoot = "/nix/var/nix/gcroots/config-graft";
                  environment.managedJson = lib.mapAttrs (_: entry: entry // { systemdService = "app@one"; }) entries;
                })
              )
            );
          activationIn = target: { ${target} = unitEntry; };
          inUnitDirectory = "systemd sets up for `app` only at its start";
        in
        {
          accepted = failedAssertions (unitConfig {
            "/srv/a.json" = startPathEntry;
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
          dynamicUserInstance = failsInstance {
            serviceConfig.DynamicUser = true;
          } (activationIn "/srv/a.json") "has a DynamicUser";
          hidingInstance = failsInstance {
            serviceConfig.TemporaryFileSystem = "/nix/var";
          } { "/srv/a.json" = startPathEntry; } "hides or replaces";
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
          basePathIsTarget = fails {
            "/srv/a.json" = runtimeEntry;
            "/srv/.a.json.config-graft-base".settings.a = 1;
          } "also the target of a managed entry";
        };
    }
    {
      # At the real BASE root, which nothing here writes: only assertions are read.
      name = "a start-path entry whose unit hides the BASE links is refused, naming the setting";
      expected = {
        runtimeSource = [ "TemporaryFileSystem" ];
        rootDirectory = [ "RootDirectory" ];
        rootImage = [ "RootImage" ];
        temporary = [ "TemporaryFileSystem" ];
        temporaryParent = [ "TemporaryFileSystem" ];
        inaccessible = [ "InaccessiblePaths" ];
        inaccessibleThenBound = [ "InaccessiblePaths" ];
        replaced = [ "BindPaths" ];
        readOnly = [ "BindReadOnlyPaths" ];
        deeper = [ "TemporaryFileSystem" ];
        spelled = {
          trailing = [ "TemporaryFileSystem" ];
          doubled = [ "InaccessiblePaths" ];
          dotted = [ "BindReadOnlyPaths" ];
          root = [ "TemporaryFileSystem" ];
        };
        accepted = {
          hostRoot = [ ];
          startOnly = [ ];
          boundBack = [ ];
          boundBackSpelled = [ ];
          elsewhere = [ ];
          strict = [ ];
          activation = [ ];
        };
      };
      actual =
        let
          refusalsOf =
            entry: serviceConfig:
            lib.concatMap (message: lib.take 1 (builtins.match ".*, whose ([A-Za-z]+) hides.*" message)) (
              builtins.filter (lib.hasInfix "hides or replaces") (
                map (lib.replaceStrings [ "\n" ] [ " " ]) (
                  failedAssertions (
                    nixosConfig (_: {
                      systemd.services.app.serviceConfig = serviceConfig // {
                        ExecStart = "/bin/app";
                      };
                      environment.managed.baseRoot = "/nix/var/nix/gcroots/config-graft";
                      environment.managedJson."/srv/a.json" = entry;
                    })
                  )
                )
              )
            );
          refusals = refusalsOf startPathEntry;
          hidden.TemporaryFileSystem = "/nix/var";
        in
        {
          runtimeSource = refusalsOf runtimeEntry hidden;
          rootDirectory = refusals { RootDirectory = "/srv/root"; };
          rootImage = refusals { RootImage = "/srv/root.img"; };
          temporary = refusals { TemporaryFileSystem = "/nix/var/nix:ro,mode=755"; };
          temporaryParent = refusals { TemporaryFileSystem = [ "/srv /" ]; };
          inaccessible = refusals { InaccessiblePaths = [ "-/nix/var/nix/gcroots" ]; };
          inaccessibleThenBound = refusals {
            InaccessiblePaths = "/nix/var";
            BindPaths = "/nix/var/nix/gcroots/config-graft";
          };
          replaced = refusals { BindPaths = "/srv/var:/nix/var"; };
          readOnly = refusals { BindReadOnlyPaths = [ "/nix" ]; };
          deeper = refusals {
            TemporaryFileSystem = "/nix/var/nix";
            BindPaths = "/nix/var";
          };
          spelled = {
            trailing = refusals { TemporaryFileSystem = "/nix/var/:ro"; };
            doubled = refusals { InaccessiblePaths = "-/nix//var"; };
            dotted = refusals { BindReadOnlyPaths = "/srv:/nix/./var/nix/gcroots/"; };
            root = refusals { TemporaryFileSystem = "//"; };
          };
          accepted = {
            hostRoot = refusals {
              RootDirectory = "/";
              RootImage = "";
            };
            startOnly = refusals {
              RootDirectory = "/srv/root";
              RootDirectoryStartOnly = true;
            };
            boundBack = refusals (hidden // { BindPaths = [ "/nix/var/nix/gcroots/config-graft" ]; });
            boundBackSpelled = refusals (
              hidden // { BindPaths = "/nix/var/nix/gcroots/config-graft/:/nix/var/nix/gcroots//config-graft"; }
            );
            elsewhere = refusals {
              TemporaryFileSystem = "/nix/variety /srv";
              InaccessiblePaths = "/nix/var/log";
              BindReadOnlyPaths = "/nix/store";
            };
            strict = refusals {
              ProtectSystem = "strict";
              ReadOnlyPaths = "/nix";
            };
            activation = refusalsOf unitEntry hidden;
          };
        };
    }
    {
      name = "a `systemdService` with no ExecStart in the configuration warns";
      expected = {
        misspelt = true;
        defined = [ ];
        instance = [ ];
        instanceOfUndefined = true;
        besideTemplate = true;
        definedInstance = [ ];
      };
      actual =
        let
          warningsOf =
            systemdService: services:
            (nixosConfig (_: {
              systemd = { inherit services; };
              environment.managedJson."/srv/a.json" = unitEntry // {
                inherit systemdService;
              };
            })).warnings;
          defined.serviceConfig.ExecStart = "/bin/app";
        in
        {
          instance = warningsOf "app@one" { "app@" = defined; };
          besideTemplate = warningsOf "app" { "app@" = defined; } != [ ];
          instanceOfUndefined = warningsOf "app@one" { "other@" = defined; } != [ ];
          definedInstance = warningsOf "app@one" { "app@one" = defined; };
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
  ];
}
