# `checks.<system>.reconciler`: reconcilers built straight from the reconciler
# (`reconciler/lib.nix`), with the real binary, no module involved. `cases` are
# pure evaluations, of the overrides among them; `dryRunRun` hands `--dry-run` to
# reconcilers whose overrides replace what runs before the graft; `docsExampleRun`
# runs the example under "Writing your own" in docs/reconciler.md as the flake's
# `lib.mkReconciler` builds it; `examplesRun` puts a flag holding a comma
# through `bin/reconcile`: a merge that keeps the app's own keys, and a second
# run that leaves the file alone and reports nothing but its check. What each
# phase does is the phases' spec's (`phases/`).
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

  json = name: settings: (pkgs.formats.json { }).generate name settings;

  # `bin/reconcile` of a file reconciler for `format` on `target` with DESIRED
  # `desired` and `configGraftArgs`.
  reconcile =
    {
      format ? "json",
      target,
      desired,
      configGraftArgs ? [ ],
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
      })
    }/bin/reconcile ''";

  examplesRun =
    pkgs.runCommand "config-graft-reconciler-examples"
      {
        nativeBuildInputs = [ pkgs.jq ];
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
        pkgs = overlaidPkgs;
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

  # Whether a file reconciler with `attrs` builds, as far as evaluation can tell.
  evaluates = attrs: (builtins.tryEval (reconciler.mkReconciler attrs).drvPath).success;

  cases = [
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
  cat ${examplesRun} ${dryRunRun} ${docsExampleRun} >> $out
''
