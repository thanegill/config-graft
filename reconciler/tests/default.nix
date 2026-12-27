# `checks.<system>.reconciler`: reconcilers built straight from the reconciler
# (`reconciler/lib.nix`), with the real binary, no module involved. `cases` are
# pure evaluations; `dryRunRun` hands `--dry-run` to reconcilers whose overrides
# replace what runs before the graft; `orderRun` checks which phases run, and in
# what order; `triggerRun` checks what a unit entry's restart trigger changes
# with; `examplesRun` puts the decode and encode examples
# (decode-encode.nix) and an `args` element holding a comma through
# `bin/reconcile`: a merge that keeps the app's own keys, a second run that
# leaves the file alone and reports nothing but its check, a first apply, and
# the example's own case; `exitRun` runs reconcilers whose `reloadPhase` or last
# hook always exits, written out so that shellcheck sees the `exit`; and
# examples.nix runs docs/reconciler.md's examples for real apps. What
# config-graft does with `--decode` and `--encode` is the Rust suite's, and what
# each phase does is the phases' spec's (`phases/`).
{
  lib,
  pkgs,
  package,
}:
let
  reconciler = import ../lib.nix {
    inherit lib pkgs;
    config-graft = package;
    inherit
      (import ../scripts {
        inherit pkgs;
        runSpecs = false;
      })
      config-graft-running-apps
      config-graft-base
      ;
  };
  examples = import ./decode-encode.nix { inherit lib pkgs; };
  appExamples = import ./examples.nix { inherit lib pkgs reconciler; };

  json = name: settings: (pkgs.formats.json { }).generate name settings;

  # `bin/reconcile` of a file reconciler for `format` on `target` with DESIRED
  # `desired`, `configGraftArgs` and `phases`, a `decode` and `encode` pair.
  reconcile =
    {
      format ? "json",
      target,
      desired,
      configGraftArgs ? [ ],
      phases ? { },
    }:
    "${
      reconciler.mkReconciler (
        {
          name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${target}";
          inherit
            format
            target
            desired
            configGraftArgs
            ;
        }
        // lib.mapAttrs' (phase: lib.nameValuePair "${phase}Phase") phases
      )
    }/bin/reconcile ''";

  examplesRun =
    pkgs.runCommand "config-graft-reconciler-examples"
      {
        nativeBuildInputs = [
          pkgs.jq
          pkgs.mozlz4a
        ];
      }
      ''
        set -euo pipefail
        fail() { echo "$1"; exit 1; }
        # Runs `$2` again on target `$1` and checks it left the file's bytes and
        # inode alone and printed nothing but its check's line.
        unchanged() {
          before=$(stat -c %i:%Y "$1")
          cp -- "$1" written
          "$2" >second.log 2>&1
          cmp -s -- "$1" written && [ "$(stat -c %i:%Y "$1")" = "$before" ] \
            || fail "a second run rewrote $1"
          if grep -v '^config-graft: Reconciling managed ' second.log; then
            fail "a second run of $1 reported more than its check"
          fi
        }

        firefox() {
          ${reconcile {
            target = "search.json.mozlz4";
            desired = json "search.json" {
              engines = [
                {
                  id = "bing";
                  _metaData.hidden = true;
                }
              ];
            };
            configGraftArgs = [ "--merge-key=engines=id" ];
            phases = examples.firefox;
          }}
        }
        echo '{"version": 14, "engines": [{"id": "bing", "_isConfigEngine": true, "_metaData": {"order": 2}}], "metaData": {"useSavedOrder": false}}' \
          | mozlz4a - search.json.mozlz4
        firefox
        [ "$(head -c 7 search.json.mozlz4)" = mozLz40 ] || fail "search.json.mozlz4 lost its wrapper"
        [ "$(mozlz4a -d search.json.mozlz4 | jq -cS .)" = '{"engines":[{"_isConfigEngine":true,"_metaData":{"hidden":true,"order":2},"id":"bing"}],"metaData":{"useSavedOrder":false},"version":14}' ] \
          || fail "the engine record was not merged into Firefox's: $(mozlz4a -d search.json.mozlz4)"
        unchanged search.json.mozlz4 firefox
        rm search.json.mozlz4
        firefox
        [ "$(mozlz4a -d search.json.mozlz4 | jq -cS .)" = '{"engines":[{"_metaData":{"hidden":true},"id":"bing"}]}' ] \
          || fail "a first apply did not write the records alone"

        gz() {
          ${reconcile {
            target = "config.json.gz";
            desired = json "config.json" { theme = "dark"; };
            phases = examples.gzip;
          }}
        }
        echo '{"app": 1}' | gzip -n > config.json.gz
        gz
        [ "$(head -c 2 config.json.gz | od -An -tx1 | tr -d ' ')" = 1f8b ] || fail "config.json.gz is not gzipped"
        [ "$(gzip -dc config.json.gz | jq -cS .)" = '{"app":1,"theme":"dark"}' ] || fail "the gzipped file was not merged"
        unchanged config.json.gz gz
        rm config.json.gz
        gz
        [ "$(gzip -dc config.json.gz | jq -cS .)" = '{"theme":"dark"}' ] || fail "a first apply did not write a gzipped file"

        bannered() {
          ${reconcile {
            target = "app.json";
            desired = json "app.json" { theme = "dark"; };
            phases = examples.banner;
          }}
        }
        printf '// written by app 2.1 -- do not edit\n{"app": 1}\n' > app.json
        bannered
        [ "$(head -n 1 app.json)" = '// written by app 2.1 -- do not edit' ] || fail "the app's banner was not kept"
        [ "$(tail -n +2 app.json | jq -cS .)" = '{"app":1,"theme":"dark"}' ] || fail "the bannered file was not merged"
        unchanged app.json bannered
        rm app.json
        bannered
        printf '// generated by example-app; do not edit\n{\n  "theme": "dark"\n}\n' | cmp -s - app.json \
          || fail "a first apply did not write the default banner and then the document"
        printf '{"app": 1}\n' > app.json
        bannered
        [ "$(head -n 1 app.json)" = '// generated by example-app; do not edit' ] || fail "a file without a banner did not gain the default"
        [ "$(tail -n +2 app.json | jq -cS .)" = '{"app":1,"theme":"dark"}' ] || fail "the file without a banner was not merged"

        backup() {
          ${reconcile {
            format = "toml";
            target = "backup.toml.gz";
            desired = examples.backupSource;
            phases = examples.gzip;
          }}
        }
        printf '# kept by the app\nretention = 7\n\n[window]\nstart = 2025-06-01T00:00:00Z\n' | gzip -n > backup.toml.gz
        backup
        gzip -dc backup.toml.gz > backup.toml
        grep -A1 -x '\[window\]' backup.toml | grep -qx 'start = 2026-01-01T02:00:00Z' \
          || fail "the datetime did not reach the target unquoted, under [window]: $(cat backup.toml)"
        grep -qx 'start = "manual"' backup.toml || fail "a string outside [window] was unquoted"
        grep -qx 'retention = 7' backup.toml && grep -qx '# kept by the app' backup.toml \
          || fail "the app's key or comment was lost: $(cat backup.toml)"
        unchanged backup.toml.gz backup
        rm backup.toml.gz
        backup
        gzip -dc backup.toml.gz | cmp -s - ${examples.backupSource} || fail "a first apply did not write DESIRED gzipped"

        ${lib.concatStrings (
          lib.mapAttrsToList
            (name: configGraftArgs: ''
              ${name}() {
                ${reconcile {
                  target = "unwrapped.json";
                  desired = json "unwrapped.json" { theme = "dark"; };
                  inherit configGraftArgs;
                  phases = examples.gzip // {
                    encode = "cat -- \"$in\" >\"$out\"";
                  };
                }}
              }
            '')
            {
              checked = [ ];
              unchecked = [ "--no-encode-check" ];
            }
        )}
        echo '{"app": 1}' | gzip -n > unwrapped.json
        cp unwrapped.json wrapped.json
        if checked 2>checked.log; then
          fail "an encode that drops the wrapper passed the check"
        fi
        grep -q 'does not turn back into the reconciled document' checked.log \
          && cmp -s unwrapped.json wrapped.json || fail "the refused encode wrote, or said nothing: $(cat checked.log)"
        unchecked
        [ "$(jq -cS . unwrapped.json)" = '{"app":1,"theme":"dark"}' ] \
          || fail "--no-encode-check did not write the plain document"

        keyed() {
          ${reconcile {
            target = "keyed.json";
            desired = json "keyed.json" {
              servers = [
                {
                  name = "a";
                  port = 2;
                }
              ];
            };
            configGraftArgs = [
              "--merge-key"
              "name,id"
            ];
          }}
        }
        printf '{"servers": [{"id": "x", "name": "a", "port": 1, "app": true}]}\n' > keyed.json
        keyed
        [ "$(jq -cS . keyed.json)" = '{"servers":[{"app":true,"id":"x","name":"a","port":2}]}' ] \
          || fail "an args element holding a comma did not reach config-graft as one: $(cat keyed.json)"
        unchanged keyed.json keyed

        grep -q 'preDecode or postDecode is set without decodePhase' ${
          pkgs.testers.testBuildFailure (reconciler.mkReconciler { preDecode = "true"; })
        }/testBuildFailure.log || fail "a hook without its program did not fail the build"
        grep -q '`decode` is set without `encode`.*cat -- "$in" >"$out".*--no-encode-check' ${
          pkgs.testers.testBuildFailure (reconciler.mkReconciler { decodePhase = "true"; })
        }/testBuildFailure.log || fail "a decode without an encode did not fail the build"
        test -x ${reconciler.mkReconciler { encodePhase = "true"; }}/bin/encode
        echo "reconciler examples ok" > $out
      '';

  # `--dry-run` is read before any phase, so an override of the phases keeps it.
  dryRunRun =
    let
      desired = json "dry.json" { theme = "dark"; };
      args = {
        format = "json";
        target = "dry.json";
        inherit desired;
      };
      plain = reconciler.mkReconciler args;
      reconcilers = {
        inherit plain;
        added = plain.overrideAttrs {
          phases = [
            "mine"
            "graft"
          ];
          minePhase = "umask 077";
        };
        phases = plain.overrideAttrs { phases = [ "graft" ]; };
        prefixed = reconciler.mkReconciler (args // { dryRunPrefix = "config-graft: would run "; });
      };
    in
    pkgs.runCommand "config-graft-reconciler-dry-run" { } (
      ''
        fail() { echo "$1"; exit 1; }
        ln -s /nowhere link
      ''
      + lib.concatStrings (
        lib.mapAttrsToList (name: drv: ''
          ${drv}/bin/reconcile link --dry-run > ${name}.out || fail "${name}: the dry run failed"
          grep -q 'config-graft json dry.json ${desired}' ${name}.out || fail "${name}: the graft was not reported"
          [ ! -e dry.json ] || fail "${name}: --dry-run wrote the target"
          [ "$(readlink link)" = /nowhere ] || fail "${name}: --dry-run recorded BASE"
        '') reconcilers
      )
      + ''
        grep -q '^config-graft: would run config-graft json' prefixed.out || fail "dryRunPrefix was not printed"
        # An option in the link's place would otherwise be the link, and the run real.
        status=0
        ${plain}/bin/reconcile --dry-run > noLink.out 2>&1 || status=$?
        [ "$status" = 2 ] && [ ! -e dry.json ] || fail "--dry-run was taken as the link: $status, $(cat noLink.out)"
        ${plain}/bin/reconcile "" --dry-run > noLink.out || fail "a dry run without a link failed"
        grep -q 'config-graft json dry.json' noLink.out && [ ! -e dry.json ] || fail "a dry run without a link wrote"
        # A misspelt `--dry-run` would otherwise be ignored, and the run real.
        refused() {
          status=0
          ${plain}/bin/reconcile "$@" > refused.out 2>&1 || status=$?
          [ "$status" = 2 ] && [ ! -e dry.json ] && grep -qF '[<link> [--dry-run]]' refused.out \
            || fail "not refused: $*: $status, $(cat refused.out)"
        }
        refused link --dryrun
        refused "" --dryrun
        refused link --dry-run --verbose
        refused link "" --dry-run
        ln -s /nowhere "$PWD/real"
        ${plain}/bin/reconcile "$PWD/real" "" > real.out && [ -e dry.json ] || fail "an empty second argument is no real run"
        touch $out
      ''
    );

  exitRun = pkgs.runCommand "config-graft-reconciler-exit" { } (
    lib.concatStrings (
      lib.mapAttrsToList
        (name: hooks: ''
          ${
            reconciler.mkReconciler (
              {
                format = "json";
                target = "${name}.json";
                desired = json "exit.json" { theme = "dark"; };
              }
              // hooks
            )
          }/bin/reconcile "" && [ -e ${name}.json ] || { echo "${name}: failed or merged nothing"; exit 1; }
        '')
        {
          reload.reloadPhase = "exit 0";
          branches.reloadPhase = "if [[ -n $target ]]; then exit 0; else exit 1; fi";
          postRecord.postRecord = "exit 0";
          both = {
            reloadPhase = "info changed";
            postReload = "exit 0";
          };
        }
    )
    # `releasePhase` runs on any platform, however the run ended.
    + ''
      echo '{' > broken.json
      ${
        (reconciler.mkReconciler {
          format = "json";
          target = "broken.json";
          desired = json "exit.json" { theme = "dark"; };
        }).overrideAttrs
          { releasePhase = "echo released >released"; }
      }/bin/reconcile "" && { echo "a broken target was merged"; exit 1; }
      [ "$(cat released)" = released ] || { echo "a failed run did not run releasePhase"; exit 1; }
      touch $out
    ''
  );

  # What runs is what `phases` names, in its order, that holds something: a phase of
  # the user's too, and neither an empty phase's hooks nor a name with no phase.
  orderRun =
    let
      ran =
        drv:
        "$(CONFIG_GRAFT_DEBUG=1 ${drv}/bin/reconcile '' --dry-run | sed -n 's/.*: running //p' | paste -sd ' ')";
      plain = reconciler.mkReconciler {
        format = "json";
        target = "order.json";
        desired = json "order.json" { };
        reloadPhase = "info changed";
      };
      reordered = plain.overrideAttrs {
        phases = [
          "graft"
          "typo"
          "mine"
          "record"
        ];
        minePhase = "info mine";
        recordPhase = "";
        preRecord = "touch hookRan";
        postRecord = "touch hookRan";
      };
    in
    pkgs.runCommand "config-graft-reconciler-order" { } ''
      [ "${ran plain}" = "guard checkTarget base ${
        lib.optionalString (plain.quitPhase != "") "quit "
      }graft record reload${
        lib.optionalString (plain.releasePhase != "") " release"
      }" ] || { echo "the phases ran as: ${ran plain}"; exit 1; }
      [ "${ran reordered}" = "graft mine${
        lib.optionalString (plain.releasePhase != "") " release"
      }" ] || { echo "an override's phases ran as: ${ran reordered}"; exit 1; }
      [ ! -e hookRan ] || { echo "a hook of an empty phase ran"; exit 1; }
      touch $out
    '';

  # The trigger a unit entry's drop-in holds changes with the entry, and with
  # nothing else.
  triggerRun =
    let
      args = unitArgs // {
        desiredFrom.settings = {
          a = 1;
          b.c = true;
        };
      };
      unitEntry = reconciler.mkSystemdReconciler;
      updated = {
        coreutils = pkgs.hello;
        config-graft = pkgs.hello;
      };
      same = {
        tools = unitEntry.override updated args;
        # How a dry run words its report is no part of the entry.
        dryRunPrefix = unitEntry (args // { dryRunPrefix = "would run "; });
        # An update of what generates DESIRED moves its store path, and may write
        # the same values otherwise.
        generator = unitEntry (
          args
          // {
            desired = pkgs.writeText "b.json" "{ }";
            nextBase = pkgs.writeText "c.json" "{ }";
          }
        );
        # The builder's own phase order, written out.
        phases = unitEntry (args // { inherit (unitEntry args) phases; });
      };
      different = {
        settings = unitEntry (args // { desiredFrom.settings.a = 1; });
        kept = unitEntry (
          args
          // {
            desiredFrom.settings = args.desiredFrom.settings // {
              a = {
                _keep = true;
                value = 1;
              };
            };
          }
        );
        source = unitEntry (args // { desiredFrom.source = "/nix/store/a.json"; });
        desired = (unitEntry args).overrideAttrs { desired = pkgs.writeText "a.json" "{ }"; };
        nextBase = (unitEntry args).overrideAttrs { nextBase = pkgs.writeText "a.json" "{ }"; };
        flags = unitEntry (args // { configGraftArgs = [ "--keep=a" ]; });
        target = unitEntry (args // { target = "/srv/other.json"; });
        format = unitEntry (args // { format = "yaml"; });
        createIfMissing = unitEntry (args // { createIfMissing = false; });
        hook = (unitEntry args).overrideAttrs { postGraft = "info merged"; };
        phase = (unitEntry args).overrideAttrs (old: {
          graftPhase = old.graftPhase + "info merged";
        });
        argument = unitEntry (args // { postGraft = "info merged"; });
        phases = (unitEntry args).overrideAttrs (old: {
          phases = lib.remove "guard" old.phases;
        });
        encode = (unitEntry args).overrideAttrs { encodePhase = "cat \"$in\" >\"$out\""; };
        attribute = (unitEntry args).overrideAttrs { mine = "x"; };
        decodeEncodeFlags = (unitEntry args).overrideAttrs (old: {
          decodeEncodeFlags = old.decodeEncodeFlags ++ [ "--no-encode-check" ];
        });
        tool = (unitEntry args).overrideAttrs (old: {
          runtimeInputs = old.runtimeInputs ++ [ pkgs.gzip ];
        });
      };
      triggerOf =
        drv: "$(grep -h ^X-ConfigGraft-Triggers= ${drv}/lib/systemd/system/app.service.d/*.conf)";
      dropInOf = drv: "$(cat ${drv}/lib/systemd/system/app.service.d/*.conf)";
    in
    pkgs.runCommand "config-graft-reconciler-trigger" { } (
      ''
        fail() { echo "$1"; exit 1; }
        dropIn=${dropInOf (unitEntry args)}
        entry=${triggerOf (unitEntry args)}
        echo "$entry" | grep -qxE 'X-ConfigGraft-Triggers=[0-9a-f]{64}' || fail "not a hash: $entry"
      ''
      + lib.concatStrings (
        lib.mapAttrsToList (name: drv: ''
          [ "${dropInOf drv}" = "$dropIn" ] || fail "${name}: restarts the unit"
        '') same
        ++ lib.mapAttrsToList (name: drv: ''
          other=${triggerOf drv}
          [ "$other" != "$entry" ] || fail "${name}: does not restart the unit"
        '') different
      )
      + ''
        touch $out
      ''
    );

  # A reconciler with only an encode phase builds only `bin/encode`.
  encodeOnly = reconciler.mkReconciler { encodePhase = "cat \"$in\" >\"$out\""; };

  # What NixOS's builder makes of an entry tied to a unit.
  unitArgs = {
    systemd = "/systemd";
    escapeSystemdExecArgs = lib.escapeShellArgs;
    startDirectory = "/start";
    baseRoot = "/gcroots";
    runtimeBaseRoot = "/runtime-base";
    desiredFrom = null;
    baseLinkPath = "json/app.json";
    baseKey = "app.json";
    unit = "app";
    format = "json";
    target = "/srv/app.json";
    desired = pkgs.writeText "a.json" "{}";
  };

  cases = [
    {
      name = "`override` swaps the base's inputs, and keeps the builder's arguments";
      expected = {
        tools = [
          "coreutils"
          (lib.getName package)
          "config-graft-running-apps"
          "config-graft-base"
        ];
        target = "a.json";
      };
      actual =
        let
          drv = reconciler.mkFileReconciler.override { config-graft = package; } { target = "a.json"; };
        in
        {
          tools = map lib.getName drv.tools;
          inherit (drv) target;
        };
    }
    {
      name = "an `overrideAttrs` keeps the drop-in in step, read through `finalAttrs`";
      expected = "other";
      actual =
        ((reconciler.mkSystemdReconciler unitArgs).overrideAttrs { unit = "other"; })
        .systemdUnitDropIn.unit;
    }
    {
      # The prologue is no phase, so whatever an override runs comes after it.
      name = "an override that drops every phase keeps a unit entry's check of the service's mounts";
      expected = true;
      actual =
        lib.hasInfix "\n  checkMounts\n"
          ((reconciler.mkSystemdReconciler unitArgs).overrideAttrs {
            phases = [ ];
          }).apps.reconcile.text;
    }
    {
      name = "a reconciler passes `--decode` and `--encode` only for the programs it builds";
      expected = {
        encodeOnly = [
          "--encode"
          (lib.getExe encodeOnly.apps.encode)
        ];
        none = [ ];
      };
      actual = {
        encodeOnly = encodeOnly.decodeEncodeFlags;
        none = (reconciler.mkReconciler { }).decodeEncodeFlags;
      };
    }
    {
      name = "a unit entry's trigger tells what an override did to `decodeEncodeFlags`, not where its programs are";
      expected = {
        updated = true;
        updatedOverride = true;
        dropped = false;
      };
      actual =
        let
          inherit (reconciler) mkSystemdReconciler;
          args = unitArgs // {
            encodePhase = "cat \"$in\" >\"$out\"";
          };
          updated = mkSystemdReconciler.override { coreutils = pkgs.hello; } args;
          unchecked =
            drv:
            drv.overrideAttrs (old: {
              decodeEncodeFlags = old.decodeEncodeFlags ++ [ "--no-encode-check" ];
            });
          entry = mkSystemdReconciler args;
          triggerOf =
            drv:
            lib.findFirst (lib.hasPrefix "X-ConfigGraft-Triggers=") null (
              lib.splitString "\n" drv.systemdUnitDropIn.text
            );
        in
        {
          updated = triggerOf updated == triggerOf entry;
          updatedOverride = triggerOf (unchecked updated) == triggerOf (unchecked entry);
          dropped = triggerOf (entry.overrideAttrs { decodeEncodeFlags = [ ]; }) == triggerOf entry;
        };
    }
    {
      name = "an entry looks for a change before its merge only once it runs a `reloadPhase`";
      expected = {
        unset = false;
        hooksAlone = false;
        set = true;
        emptied = false;
        unlisted = false;
      };
      actual =
        let
          plain = reconciler.mkReconciler { };
          set = plain.overrideAttrs (old: {
            reloadPhase = old.reloadPhase + "info changed";
          });
          looksForChange = drv: lib.hasInfix "\nreloads=1\n" drv.apps.reconcile.text;
        in
        {
          unset = looksForChange plain;
          hooksAlone = looksForChange (
            plain.overrideAttrs {
              preReload = "info before";
              postReload = "info after";
            }
          );
          set = looksForChange set;
          emptied = looksForChange (set.overrideAttrs { reloadPhase = ""; });
          unlisted = looksForChange (set.overrideAttrs { phases = lib.remove "reload" set.phases; });
        };
    }
    {
      name = "an attribute of the user's is a variable of the program, whatever its name, and the build's own are not";
      expected = [
        "myVariable"
        "src"
      ];
      actual =
        lib.subtractLists (reconciler.mkReconciler { }).exportedAttributes
          (reconciler.mkReconciler {
            name = "app";
            src = ./.;
            env.LANG = "C";
            buildCommand = "";
            preferLocalBuild = false;
            meta.description = "x";
            passthru.x = 1;
            myVariable = "y";
          }).exportedAttributes;
    }
  ];

  failures = builtins.filter (c: c.actual != c.expected) (cases ++ appExamples.cases);
  report = c: "  ${c.name}: expected ${builtins.toJSON c.expected}, got ${builtins.toJSON c.actual}";
in
assert lib.assertMsg (failures == [ ]) (
  "reconciler assertions failed:\n" + lib.concatMapStringsSep "\n" report failures
);
pkgs.runCommand "config-graft-reconciler-tests" { } ''
  echo "${
    toString (builtins.length (cases ++ appExamples.cases))
  } reconciler assertions passed" > $out
  cat ${examplesRun} ${dryRunRun} ${orderRun} ${exitRun} ${triggerRun} ${toString appExamples.runs} >> $out
''
