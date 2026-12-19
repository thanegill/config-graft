# `checks.<system>.reconciler`: reconcilers built straight from the reconciler
# (`reconciler/lib.nix`), with the real binary, no module involved. `cases` are
# pure evaluations, of the three overrides among them; `examplesRun` puts the decode and encode examples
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
  examples = import ./decode-encode.nix { inherit pkgs; };

  # A file reconciler with the real binary, `attrs` and then `extension`.
  file =
    attrs: extension:
    ((reconciler.mkReconciler attrs).override { config-graft = package; }).overrideAttrs extension;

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
      file {
        name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${target}";
        inherit
          format
          target
          desired
          configGraftArgs
          ;
      } extension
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
        echo "reconciler examples ok" > $out
      '';

  # A reconciler with only an encode phase builds only `bin/encode`.
  encodeOnly = reconciler.mkReconciler { encodePhase = "cat \"$decoded\" >\"$result\""; };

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
