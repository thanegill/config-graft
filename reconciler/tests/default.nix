# `checks.<system>.reconciler`: reconcilers built straight from the reconciler
# (`reconciler/lib.nix`), with the real binary, no module involved. `cases` are
# pure evaluations of the three overrides; `examplesRun` puts an `args` element holding a comma through `bin/reconcile`:
# a merge that keeps the app's own keys, and a second run that leaves the file
# alone and reports nothing but its check. What each phase does is the phases'
# spec's (`phases/`).
{
  lib,
  pkgs,
  package,
}:
let
  reconciler = import ../lib.nix {
    inherit lib pkgs;
    inherit
      (import ../scripts {
        inherit pkgs;
        runSpecs = false;
      })
      config-graft-while-running
      ;
  };

  json = name: settings: (pkgs.formats.json { }).generate name settings;

  # `bin/reconcile` of a file reconciler for `format` on `target` with DESIRED
  # `desired` and `configGraftArgs`, with the real binary.
  reconcile =
    {
      format ? "json",
      target,
      desired,
      configGraftArgs ? [ ],
    }:
    "${
      (reconciler.mkFileReconciler.override { config-graft = package; }) {
        name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${target}";
        inherit
          format
          target
          desired
          configGraftArgs
          ;
      }
    }/bin/reconcile ''";

  examplesRun =
    pkgs.runCommand "config-graft-reconciler-examples" { nativeBuildInputs = [ pkgs.jq ]; }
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

  # What NixOS's builder makes of an entry tied to a unit.
  unitArgs = {
    systemd = "/systemd";
    escapeSystemdExecArgs = lib.escapeShellArgs;
    seedRoot = "/run/config-graft/seeds";
    unit = "app";
    credentialId = "config-graft-json-app";
  };

  cases = [
    {
      name = "`overrideReconcilerAttrs` re-runs the builder, a build-only argument included";
      expected = "/elsewhere/config-graft-json-app";
      actual =
        ((reconciler.mkSystemdReconciler unitArgs).overrideReconcilerAttrs { seedRoot = "/elsewhere"; })
        .seed;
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
  ];

  failures = builtins.filter (c: c.actual != c.expected) cases;
  report = c: "  ${c.name}: expected ${builtins.toJSON c.expected}, got ${builtins.toJSON c.actual}";
in
assert lib.assertMsg (failures == [ ]) (
  "reconciler assertions failed:\n" + lib.concatMapStringsSep "\n" report failures
);
pkgs.runCommand "config-graft-reconciler-tests" { } ''
  echo "${toString (builtins.length cases)} reconciler assertions passed" > $out
  cat ${examplesRun} >> $out
''
