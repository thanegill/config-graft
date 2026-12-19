# An entry's `reconciler` option: how the module applies it (a function over
# the module's reconciler, a start-path entry's included, one definition only),
# the warning for a phase it replaces, and the variables table in
# docs/reconciler.md; then `reconcilerOptionRun`, which runs an override's
# `configGraftArgs` and an `args` element holding a comma through the generated
# snippet and the real binary. The reconciler's own examples run without the
# modules (reconciler/tests/).
{ t }:
let
  inherit (t)
    entry
    fileReconcile
    hmConfig
    lib
    package
    pkgs
    unitConfig
    ;

  # The activation snippet of a `format` entry on `target` with `overrides`.
  reconcilerScript =
    format: target: overrides:
    fileReconcile {
      inherit lib pkgs target;
      format = {
        name = format;
      };
      entry = entry (
        {
          inherit package;
          format = pkgs.formats.${format} { };
        }
        // overrides
      );
    };

  reconcilerOptionRun =
    pkgs.runCommand "config-graft-module-reconciler-option" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        set -euo pipefail
        run() { "$@"; }
        fail() { echo "$1"; exit 1; }
        _prev=""
        ${reconcilerScript "json" "indented.json" {
          settings.a = 1;
          reconciler = old: {
            configGraftArgs = old.configGraftArgs ++ [
              "--indent"
              "4"
            ];
          };
        }}
        printf '{\n    "a": 1\n}\n' | cmp -s - indented.json \
          || fail "an override's --indent 4 did not reach config-graft: $(cat indented.json)"

        printf '{"servers": [{"id": "x", "name": "a", "port": 1, "app": true}]}\n' > keyed.json
        ${reconcilerScript "json" "keyed.json" {
          settings.servers = [
            {
              name = "a";
              port = 2;
            }
          ];
          args = [
            "--merge-key"
            "name,id"
          ];
        }}
        [ "$(jq -cS . keyed.json)" = '{"servers":[{"app":true,"id":"x","name":"a","port":2}]}' ] \
          || fail "an args element holding a comma did not reach config-graft as one: $(cat keyed.json)"

        echo "reconciler option ok" > $out
      '';

  # The warnings a home-manager entry's `reconciler` raises.
  overrideWarnings =
    reconciler:
    (hmConfig {
      managedJson."app.json" = {
        settings.a = 1;
        inherit reconciler;
      };
    }).warnings;

  # A home-manager entry's reconciler, as the module builds it.
  hmReconciler =
    overrides:
    (hmConfig {
      managedJson."app.json" = {
        settings.a = 1;
      }
      // overrides;
    }).home.managed.reconcilers.managedJson."app.json";
in
{
  inherit
    reconcilerOptionRun
    hmReconciler
    ;

  cases = [
    {
      name = "a function reconciler is applied to the module's, which keeps the entry's attributes";
      expected = {
        target = "/home/probe/app.json";
        format = "json";
        postGraft = "info done\n";
        preGraft = "";
      };
      actual = {
        inherit (hmReconciler { reconciler = _: { postGraft = "info done\n"; }; })
          target
          format
          postGraft
          preGraft
          ;
      };
    }
    {
      # One override for both: it applies on top of the start-path reconciler.
      name = "a start-path entry's override applies on top of its start-path reconciler";
      expected = {
        startPath = true;
        runsGuard = false;
        postCleanup = "touch done\n";
      };
      actual =
        let
          drv =
            (unitConfig {
              "/srv/a.json" = {
                systemdService = "app";
                mode = "startPath";
                settings.a = 1;
                reconciler = _: { postCleanup = "touch done\n"; };
              };
            }).environment.managed.reconcilers.managedJson."/srv/a.json";
        in
        {
          inherit (drv) startPath;
          runsGuard = builtins.elem "guard" drv.phases;
          inherit (drv) postCleanup;
        };
    }
    {
      name = "an override that replaces a phase carrying a safety rule warns, one that keeps it does not";
      expected = {
        replaced = true;
        extended = [ ];
        hooked = [ ];
      };
      actual = {
        replaced = lib.any (lib.hasInfix "home.managedJson.\"app.json\".reconciler replaces `graftPhase`") (
          overrideWarnings (_: {
            graftPhase = "config-graft json \"$target\" \"$desired\"";
          })
        );
        extended = overrideWarnings (old: {
          graftPhase = old.graftPhase + "info done";
        });
        hooked = overrideWarnings (_: {
          postGraft = "info done";
        });
      };
    }
    {
      name = "a second `reconciler` definition fails the build";
      expected = false;
      actual =
        (builtins.tryEval
          (hmConfig (_: {
            imports = [
              {
                home.managedJson."app.json" = {
                  settings.a = 1;
                  reconciler = _: { };
                };
              }
              { home.managedJson."app.json".reconciler = _: { }; }
            ];
          })).home.managed.reconcilers.managedJson."app.json".drvPath
        ).success;
    }
    {
      # docs/reconciler.md's table of the variables a phase reads.
      name = "every variable a reconciler sets is in docs/reconciler.md's table";
      expected = [ ];
      actual =
        let
          doc = builtins.readFile ../../docs/reconciler.md;
          table = builtins.elemAt (lib.splitString "## The variables a phase reads" doc) 1;
        in
        builtins.filter (name: !(lib.hasInfix "| `${name}` |" table)) (
          lib.unique (
            lib.concatMap (drv: drv.exportedAttributes) [
              (hmReconciler { })
              (t.reconcilerOf { cfprefsdDomain = "com.example.app"; })
              (t.reconcilerOn false { })
              (t.fileReconciler {
                inherit lib;
                pkgs = t.hostPkgs true;
                format.name = "plist";
                entry = entry { target = "/target.plist"; };
                restartUser = "alice";
              })
              (t.directoryReconciler {
                inherit lib;
                inherit pkgs;
                target = "/tree";
                entry.source = pkgs.emptyDirectory;
              })
              (unitConfig {
                "/srv/a.json" = {
                  systemdService = "app";
                  settings.a = 1;
                };
              }).environment.managed.reconcilers.managedJson."/srv/a.json"
              (unitConfig {
                "/srv/a.json" = {
                  systemdService = "app";
                  mode = "startPath";
                  settings.a = 1;
                };
              }).environment.managed.reconcilers.managedJson."/srv/a.json"
            ]
          )
        );
    }
  ];
}
