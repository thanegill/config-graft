# `checks.<system>.reconciler`: reconcilers built straight from the reconciler
# (`reconciler/lib.nix`), with the real binary, no module involved. `cases` are
# pure evaluations, of the three overrides among them; `dryRunRun` hands `--dry-run` to
# reconcilers whose overrides replace what runs before the graft; `docsExampleRun`
# runs the example under "Writing your own" in docs/reconciler.md as the flake's
# `lib.mkReconciler` builds it; `triggerRun` checks what a unit entry's restart
# trigger changes with; `examplesRun` puts the decode and encode examples
# (decode-encode.nix) and an `args` element holding a comma through
# `bin/reconcile`: a merge that keeps the app's own keys, a second run that
# leaves the file alone and reports nothing but its check, a first apply, and
# the example's own case. What config-graft does with `--decode` and `--encode`
# is the Rust suite's, and what each phase does is the phases' spec's
# (`phases/`).
{
  lib,
  pkgs,
  package,
  # The flake's `lib`, whose reconcilers a user builds.
  configGraftLib,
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
      config-graft-while-running
      config-graft-base
      ;
  };
  examples = import ./decode-encode.nix { inherit pkgs; };

  json = name: settings: (pkgs.formats.json { }).generate name settings;

  # `bin/reconcile` of a file reconciler for `format` on `target` with DESIRED
  # `desired`, `configGraftArgs` and `extension`.
  reconcile =
    {
      format ? "json",
      target,
      desired,
      configGraftArgs ? [ ],
      extension ? _: { },
    }:
    "${
      (reconciler.mkReconciler {
        name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${target}";
        inherit
          format
          target
          desired
          configGraftArgs
          ;
      }).overrideAttrs
        extension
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
            extension = examples.firefox;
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
            extension = examples.gzip;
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
            extension = examples.banner;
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
            extension = examples.gzip;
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
                  extension = old: examples.gzip old // { encodePhase = "cat -- \"$in\" >\"$out\""; };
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
        grep -q 'decodePhase is set without encodePhase.*cat -- "$in" >"$out".*--no-encode-check' ${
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

  # The first Nix block under `heading` in docs/reconciler.md, evaluated.
  docsExample =
    heading:
    let
      section = builtins.elemAt (lib.splitString "\n## ${heading}\n" (builtins.readFile ../../docs/reconciler.md)) 1;
      block = builtins.head (
        lib.splitString "\n```" (builtins.elemAt (lib.splitString "```nix\n" section) 1)
      );
    in
    import (
      builtins.toFile "example.nix" "{ config-graft, pkgs, myConfigGraft ? pkgs.hello }:\n${block}\n"
    );

  # A `pkgs` whose overlay adds a `config-graft` of its own, as a user's may.
  overlaidPkgs = pkgs.extend (_: _: { config-graft = pkgs.hello; });

  docsExampleRun =
    let
      exampleArgs = {
        config-graft.lib = configGraftLib;
        # nixpkgs' systemd builds only on Linux.
        pkgs = overlaidPkgs // {
          systemd = pkgs.hello;
        };
      };
      written = docsExample "Writing your own" exampleArgs;
      example = written.overrideAttrs { target = "settings.json"; };
      overridden = docsExample "How it is built" exampleArgs;
    in
    assert written.target == "/var/lib/app/settings.json";
    pkgs.runCommand "config-graft-reconciler-docs-example" { } ''
      # ${toString (builtins.attrValues overridden)}
      ${example}/bin/reconcile
      printf '{\n  "theme": "dark"\n}\n' | cmp - settings.json
      touch $out
    '';

  # The trigger an activation entry's drop-in holds changes with the entry, and
  # with nothing else; a start path's names the program its unit runs, so it
  # changes with that.
  triggerRun =
    let
      # The same document from another derivation, as an update of its generator
      # makes it.
      desired = pkgs.writeText "a.json" "{}";
      args = unitArgs // {
        format = "json";
        target = "/srv/app.json";
        inherit desired;
        nextBase = desired;
      };
      activation = reconciler.mkSystemdReconciler;
      startPath =
        startPathArgs:
        reconciler.mkStartPathReconciler (
          startPathArgs // { basePath = "/srv/.app.json.config-graft-base"; }
        );
      updated = {
        coreutils = pkgs.hello;
        config-graft = pkgs.hello;
      };
      same = {
        tools = (activation args).override updated;
        # How a dry run words its report is no part of the entry.
        dryRunPrefix = activation (args // { dryRunPrefix = "would run "; });
        generator = activation (
          args
          // {
            desired = pkgs.writeText "b.json" "{}";
            nextBase = pkgs.writeText "c.json" "{}";
          }
        );
      };
      different = {
        desired = activation (args // { desired = pkgs.writeText "a.json" "{ }"; });
        nextBase = activation (args // { nextBase = pkgs.writeText "a.json" "{ }"; });
        runtime = activation (args // { desired = "/run/app.json"; });
        flags = activation (args // { configGraftArgs = [ "--keep=a" ]; });
        target = activation (args // { target = "/srv/other.json"; });
        format = activation (args // { format = "yaml"; });
        createIfMissing = activation (args // { createIfMissing = false; });
        hook = (activation args).overrideAttrs { postGraft = "info merged"; };
        phase = (activation args).overrideAttrs (old: {
          graftPhase = old.graftPhase + "info merged";
        });
        argument = activation (args // { postGraft = "info merged"; });
        phases = (activation args).overrideAttrs { postPhases = [ ]; };
        encode = (activation args).overrideAttrs { encodePhase = "cat \"$in\" >\"$out\""; };
        attribute = (activation args).overrideAttrs { mine = "x"; };
        tool = (activation args).overrideAttrs (old: {
          runtimeInputs = old.runtimeInputs ++ [ pkgs.gzip ];
        });
        startPathTools = (startPath args).override updated;
      };
      # Nothing kept, and every key kept: BASE goes from DESIRED to an empty
      # document, which in TOML is an empty file.
      unkept = activation (args // { nextBase = null; });
      allKept = activation (args // { nextBase = pkgs.writeText "empty.toml" ""; });
      triggerOf =
        drv: "$(grep -h ^X-ConfigGraft-Triggers= ${drv}/lib/systemd/system/app.service.d/*.conf)";
    in
    pkgs.runCommand "config-graft-reconciler-trigger" { nativeBuildInputs = [ pkgs.jq ]; } (
      ''
        fail() { echo "$1"; exit 1; }
        entry=${triggerOf (activation args)}
        echo "$entry" | grep -qxE 'X-ConfigGraft-Triggers=[0-9a-f]{64}' || fail "not a hash: $entry"
        startPath=${triggerOf (startPath args)}
        [ "${triggerOf unkept}" != "${triggerOf allKept}" ] || fail "an empty next BASE does not restart the unit"
        # An entry that changes no phase list holds none, so that a release which
        # orders them otherwise restarts nothing.
        entryJson=$(grep -o '/nix/store/[^ ]*-config-graft-entry.json' ${pkgs.writeText "build-command" (activation args).buildCommand})
        jq -e 'has("target") and ([.phases, .checkPhases, .dryRunPrefix] | all(. == null))' "$entryJson" >/dev/null \
          || fail "the trigger holds what the entry did not set: $(cat "$entryJson")"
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
    baseLinkPath = "json/app.json";
    baseKey = "app.json";
    unit = "app";
    credentialId = "config-graft-json-app";
  };

  cases = [
    {
      name = "`overrideReconcilerAttrs` re-runs the builder, a build-only argument included";
      expected = true;
      actual = lib.hasInfix " /elsewhere/json/app.json\n" (
        (
          (reconciler.mkStartPathReconciler (
            unitArgs
            // {
              basePath = "/srv/.app.json.config-graft-base";
              desired = "/run/app.json";
            }
          )).overrideReconcilerAttrs
          { baseRoot = "/elsewhere"; }
        ).systemdUnitDropIn.text
      );
    }
    {
      name = "`overrideReconcilerAttrs` applies before an `overrideAttrs` made first";
      expected = {
        target = "b.json";
        postGraft = "echo done";
      };
      actual = {
        inherit
          (
            ((reconciler.mkFileReconciler { target = "a.json"; }).overrideAttrs { postGraft = "echo done"; })
            .overrideReconcilerAttrs
            { target = "b.json"; }
          )
          target
          postGraft
          ;
      };
    }
    {
      name = "`override` swaps the base's inputs, and keeps the builder's arguments";
      expected = {
        tools = [
          "coreutils"
          (lib.getName package)
          "config-graft-while-running"
          "config-graft-base"
        ];
        target = "a.json";
      };
      actual =
        let
          drv = (reconciler.mkFileReconciler { target = "a.json"; }).override { config-graft = package; };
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
      name = "the flake's `lib.reconciler` runs the flake's config-graft, not one an overlay adds";
      expected = [ (lib.getName package) ];
      actual = map lib.getName (
        builtins.filter (tool: lib.hasPrefix "hello" (lib.getName tool) || tool == package)
          ((configGraftLib.reconciler overlaidPkgs).mkFileReconciler { }).tools
      );
    }
    {
      name = "`mkReconciler` takes what `stdenv.mkDerivation` does: `passthru`, a set and `finalAttrs:`";
      expected = {
        foo = 1;
        skip = [ ];
        restart = [ "com.example.App" ];
        final = "last\n";
        builds = true;
      };
      actual =
        let
          drv = reconciler.mkReconciler (finalAttrs: {
            passthru.foo = 1;
            whileRunning.restart = [ "com.example.App" ];
            postGraft = finalAttrs.preGraft;
          });
        in
        {
          inherit (drv) foo;
          inherit (drv.whileRunning) skip restart;
          final = (drv.overrideAttrs { preGraft = "last\n"; }).postGraft;
          builds = (builtins.tryEval drv.drvPath).success;
        };
    }
    {
      name = "a unit's reconciler without a `baseKey`, or a start path's without a `baseLinkPath`, throws";
      expected = {
        activation = false;
        startPath = false;
        complete = true;
      };
      actual =
        let
          builds = drv: (builtins.tryEval drv.drvPath).success;
          args = unitArgs // {
            systemd = pkgs.hello;
            format = "json";
            basePath = "/srv/.app.json.config-graft-base";
            desired = "/run/app.json";
          };
        in
        {
          activation = builds (reconciler.mkSystemdReconciler (removeAttrs args [ "baseKey" ]));
          startPath = builds (reconciler.mkStartPathReconciler (removeAttrs args [ "baseLinkPath" ]));
          complete = builds (reconciler.mkStartPathReconciler args);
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

  failures = builtins.filter (c: c.actual != c.expected) cases;
  report = c: "  ${c.name}: expected ${builtins.toJSON c.expected}, got ${builtins.toJSON c.actual}";
in
assert lib.assertMsg (failures == [ ]) (
  "reconciler assertions failed:\n" + lib.concatMapStringsSep "\n" report failures
);
pkgs.runCommand "config-graft-reconciler-tests" { } ''
  echo "${toString (builtins.length cases)} reconciler assertions passed" > $out
  cat ${examplesRun} ${dryRunRun} ${docsExampleRun} ${triggerRun} >> $out
''
