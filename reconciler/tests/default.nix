# `checks.<system>.reconciler`: reconcilers built straight from the reconciler
# (`reconciler/lib.nix`), with the real binary, no module involved. `cases` are
# pure evaluations; `dryRunRun` hands `--dry-run` to reconcilers whose overrides
# replace what runs before the graft; `triggerRun` checks what a unit entry's
# restart trigger changes with; `examplesRun` puts the decode and encode examples
# (decode-encode.nix) and an `args` element holding a comma through
# `bin/reconcile`: a merge that keeps the app's own keys, a second run that
# leaves the file alone and reports nothing but its check, a first apply, and
# the example's own case; `exitRun` runs reconcilers whose `onChangePhase` or last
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
        prePhases = plain.overrideAttrs {
          prePhases = [ "mine" ];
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
          onChange.onChangePhase = "exit 0";
          branches.onChangePhase = "if [[ -n $target ]]; then exit 0; else exit 1; fi";
          postRecord.postRecord = "exit 0";
          both = {
            onChangePhase = "info changed";
            postOnChange = "exit 0";
          };
        }
    )
    + "touch $out"
  );

  # The trigger an activation entry's drop-in holds changes with the entry, and
  # with nothing else; a start path's names the program its unit runs, so it
  # changes with that.
  triggerRun =
    let
      args = unitArgs // {
        format = "json";
        target = "/srv/app.json";
        desired = pkgs.writeText "a.json" "{}";
        desiredFrom.settings = {
          a = 1;
          b.c = true;
        };
      };
      activation = reconciler.mkSystemdReconciler;
      startPath = reconciler.mkStartPathReconciler;
      updated = {
        coreutils = pkgs.hello;
        config-graft = pkgs.hello;
      };
      same = {
        tools = activation.override updated args;
        # How a dry run words its report is no part of the entry.
        dryRunPrefix = activation (args // { dryRunPrefix = "would run "; });
        # An update of what generates DESIRED moves its store path, and may write
        # the same values otherwise.
        generator = activation (
          args
          // {
            desired = pkgs.writeText "b.json" "{ }";
            nextBase = pkgs.writeText "c.json" "{ }";
          }
        );
        # The builder's own phase order, written out.
        checkPhases = activation (
          args
          // {
            checkPhases = [
              "guard"
              "checkUnit"
            ];
          }
        );
      };
      different = {
        settings = activation (args // { desiredFrom.settings.a = 1; });
        kept = activation (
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
        source = activation (args // { desiredFrom.source = "/nix/store/a.json"; });
        desired = (activation args).overrideAttrs { desired = pkgs.writeText "a.json" "{ }"; };
        nextBase = (activation args).overrideAttrs { nextBase = pkgs.writeText "a.json" "{ }"; };
        flags = activation (args // { configGraftArgs = [ "--keep=a" ]; });
        target = activation (args // { target = "/srv/other.json"; });
        format = activation (args // { format = "yaml"; });
        createIfMissing = activation (args // { createIfMissing = false; });
        hook = (activation args).overrideAttrs { postGraft = "info merged"; };
        phase = (activation args).overrideAttrs (old: {
          graftPhase = old.graftPhase + "info merged";
        });
        argument = activation (args // { postGraft = "info merged"; });
        phases = (activation args).overrideAttrs { checkPhases = [ "guard" ]; };
        encode = (activation args).overrideAttrs { encodePhase = "cat \"$in\" >\"$out\""; };
        attribute = (activation args).overrideAttrs { mine = "x"; };
        decodeEncodeFlags = (activation args).overrideAttrs (old: {
          decodeEncodeFlags = old.decodeEncodeFlags ++ [ "--no-encode-check" ];
        });
        tool = (activation args).overrideAttrs (old: {
          runtimeInputs = old.runtimeInputs ++ [ pkgs.gzip ];
        });
        startPathTools = startPath.override updated args;
      };
      triggerOf =
        drv: "$(grep -h ^X-ConfigGraft-Triggers= ${drv}/lib/systemd/system/app.service.d/*.conf)";
    in
    pkgs.runCommand "config-graft-reconciler-trigger" { } (
      ''
        fail() { echo "$1"; exit 1; }
        entry=${triggerOf (activation args)}
        echo "$entry" | grep -qxE 'X-ConfigGraft-Triggers=[0-9a-f]{64}' || fail "not a hash: $entry"
        startPath=${triggerOf (startPath args)}
        [ "X-ConfigGraft-Triggers=$(cat ${(activation args).baseRecord}/entry)" = "$entry" ] \
          || fail "the record holds another hash than the trigger"
        [ ! -e ${(startPath args).baseRecord}/entry ] || fail "a start path records a hash it does not go by"
      ''
      + lib.concatStrings (
        lib.mapAttrsToList (name: drv: ''
          [ "${triggerOf drv}" = "$entry" ] || fail "${name}: restarts the unit"
        '') same
        ++ lib.mapAttrsToList (name: drv: ''
          other=${triggerOf drv}
          [ "$other" != "$entry" ] && [ "$other" != "$startPath" ] || fail "${name}: does not restart the unit"
        '') different
      )
      + ''
        touch $out
      ''
    );

  # Whether a file reconciler with `attrs` builds, as far as evaluation can tell.
  evaluates = attrs: (builtins.tryEval (reconciler.mkReconciler attrs).drvPath).success;

  # A reconciler with only an encode phase builds only `bin/encode`.
  encodeOnly = reconciler.mkReconciler { encodePhase = "cat \"$in\" >\"$out\""; };

  # What NixOS's builder makes of an entry tied to a unit.
  unitArgs = {
    systemd = "/systemd";
    escapeSystemdExecArgs = lib.escapeShellArgs;
    baseRoot = "/gcroots";
    desiredFrom = null;
    baseLinkPath = "json/app.json";
    baseKey = "app.json";
    unit = "app";
    credentialId = "config-graft-json-app";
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
      name = "a unit entry's hash tells what an override did to `decodeEncodeFlags`, not where its programs are";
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
        in
        {
          updated = updated.entryHash == entry.entryHash;
          updatedOverride = (unchecked updated).entryHash == (unchecked entry).entryHash;
          dropped = (entry.overrideAttrs { decodeEncodeFlags = [ ]; }).entryHash == entry.entryHash;
        };
    }
    {
      name = "an entry runs `onChange` and its hooks, and looks for a change, only once `onChangePhase` is set";
      expected = {
        unset = false;
        hooksAlone = false;
        set = true;
        emptied = false;
      };
      actual =
        let
          plain = reconciler.mkReconciler { };
          set = plain.overrideAttrs (old: {
            onChangePhase = old.onChangePhase + "info changed";
          });
          looksForChange =
            drv:
            assert lib.hasInfix "--check" drv.graftPhase == builtins.elem "onChange" drv.phases;
            builtins.elem "onChange" drv.phases;
        in
        {
          unset = looksForChange plain;
          hooksAlone = looksForChange (
            plain.overrideAttrs {
              preOnChange = "info before";
              postOnChange = "info after";
            }
          );
          set = looksForChange set;
          emptied = looksForChange (set.overrideAttrs { onChangePhase = ""; });
        };
    }
    {
      name = "a phase named in any list without an attribute that defines it fails the build";
      expected = [ ];
      actual = builtins.filter (list: evaluates { ${list} = [ "typo" ]; }) [
        "prePhases"
        "checkPhases"
        "preGraftPhases"
        "postGraftPhases"
        "postPhases"
        "phases"
        "exitHooks"
        "failureHooks"
      ];
    }
    {
      name = "a phase a list names and an attribute defines is taken";
      expected = true;
      actual = evaluates {
        postPhases = [ "mine" ];
        minePhase = "info merged";
      };
    }
    {
      name = "stdenv's own attributes are no variables of the program, and one of the user's is";
      expected = [ "myVariable" ];
      actual =
        lib.subtractLists (reconciler.mkReconciler { }).exportedAttributes
          (reconciler.mkReconciler {
            pname = "app";
            version = "1";
            src = ./.;
            env.LANG = "C";
            nativeBuildInputs = [ pkgs.jq ];
            buildInputs = [ pkgs.jq ];
            strictDeps = true;
            doCheck = false;
            dontUnpack = true;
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
  cat ${examplesRun} ${dryRunRun} ${exitRun} ${triggerRun} ${toString appExamples.runs} >> $out
''
