# An entry's `reconciler` option: how the module applies it (a function over the
# module's reconciler, a start-path entry's included, one definition only), the
# changes it refuses, the warning for a phase it replaces, the variables table in
# docs/reconciler.md, and `args` refusing what the reconciler passes; then
# `reconcilerOptionRun`, which runs an override's `configGraftArgs`, an `args`
# element holding a comma, and a dry run of overrides that replace phases, through
# the generated snippet and the real binary. The reconciler's own examples run
# without the modules (reconciler/tests/).
{ t }:
let
  inherit (t)
    entry
    failedAssertions
    fileReconcile
    hmConfig
    lib
    package
    pkgs
    unitConfig
    ;

  gzipReconciler = (import ../../reconciler/tests/decode-encode.nix { inherit pkgs; }).gzip;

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

        export DRY_RUN=1
        ${lib.concatMapStrings
          (
            reconciler:
            fileReconcile {
              inherit lib pkgs;
              format.name = "json";
              target = "dry.json";
              entry = entry {
                inherit package reconciler;
                format = pkgs.formats.json { };
                settings.a = 1;
              };
              honourDryRun = true;
            }
            + ''
              [ ! -e dry.json ] || fail "home-manager's dry run wrote: $(cat dry.json)"
            ''
          )
          [
            (_: { setupPhase = "umask 077"; })
            (_: {
              prePhases = [ "mine" ];
              minePhase = "umask 077";
            })
            (_: { phases = [ "graft" ]; })
          ]
        }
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
    gzipReconciler
    reconcilerOptionRun
    hmReconciler
    ;

  cases = [
    {
      name = "a function reconciler is applied to the module's, which keeps the entry's attributes";
      expected = {
        target = "/home/probe/app.json";
        format = "json";
        decodePhase = "gzip -dc \"$in\" >\"$out\"\n";
        postDecode = "";
      };
      actual = {
        inherit (hmReconciler { reconciler = gzipReconciler; })
          target
          format
          decodePhase
          postDecode
          ;
      };
    }
    {
      # One override for both: it applies on top of the start-path reconciler.
      name = "a start-path entry's override applies on top of its start-path reconciler";
      expected = {
        startPath = true;
        runsGuard = false;
        postGraft = "touch done\n";
      };
      actual =
        let
          drv =
            (unitConfig {
              "/srv/a.json" = {
                systemdService = "app";
                mode = "startPath";
                settings.a = 1;
                reconciler = _: { postGraft = "touch done\n"; };
              };
            }).environment.managed.reconcilers.managedJson."/srv/a.json";
        in
        {
          inherit (drv) startPath;
          runsGuard = builtins.elem "guard" drv.phases;
          inherit (drv) postGraft;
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
          graftPhase = old.graftPhase + "info merged";
        });
        hooked = overrideWarnings (_: {
          postGraft = "info merged";
        });
      };
    }
    {
      # In every list that ran it, whatever the text says.
      name = "an override that takes a phase carrying a safety rule out of what runs warns";
      expected = {
        everything = [
          "graftPhase"
          "guardPhase"
          "recordPhase"
        ];
        guard = [ "guardPhase" ];
        systemdService = [ "checkUnitPhase" ];
        added = [ ];
      };
      actual =
        let
          warned =
            rules: warnings:
            builtins.filter (
              rule:
              lib.any (lib.hasInfix ".reconciler no longer runs `${lib.removeSuffix "Phase" rule}`") warnings
            ) rules;
          rules = [
            "checkUnitPhase"
            "graftPhase"
            "guardPhase"
            "recordPhase"
          ];
        in
        {
          everything = warned rules (
            overrideWarnings (_: {
              phases = [ "checkTarget" ];
            })
          );
          guard = warned rules (
            overrideWarnings (old: {
              checkPhases = lib.remove "guard" old.checkPhases;
            })
          );
          systemdService =
            warned rules
              (unitConfig {
                "/srv/a.json" = {
                  systemdService = "app";
                  settings.a = 1;
                  reconciler = _: { checkPhases = [ "guard" ]; };
                };
              }).warnings;
          added = warned rules (
            overrideWarnings (old: {
              checkPhases = old.checkPhases ++ [ "mine" ];
              minePhase = "true";
            })
          );
        };
    }
    {
      name = "an override that takes the relaunch out of one exit list warns, naming the list";
      expected = [ "`release` in `failureHooks`" ];
      actual =
        let
          warnings =
            (t.fileReconciler {
              inherit lib;
              pkgs = t.hostPkgs true;
              format.name = "plist";
              entry = entry {
                target = "/target.plist";
                reconciler = _: { failureHooks = [ ]; };
              };
            }).warnings;
        in
        lib.concatMap (lib.concatMap (match: if builtins.isList match then match else [ ])) (
          map (builtins.split "no longer runs (`release` in `[A-Za-z]+`)") warnings
        );
    }
    {
      name = "every phase that carries a rule is listed, in each reconciler that runs it";
      expected = {
        darwin = [
          "graftPhase"
          "guardPhase"
          "quitPhase"
          "recordPhase"
          "releasePhase"
        ];
        domain = [
          "checkTargetPhase"
          "graftPhase"
          "guardPhase"
          "importPhase"
          "quitPhase"
          "recordPhase"
          "releasePhase"
        ];
        activation = [
          "checkTargetPhase"
          "checkUnitPhase"
          "cleanupPhase"
          "graftPhase"
          "guardPhase"
          "recordPhase"
        ];
        startPath = [
          "checkTargetPhase"
          "graftPhase"
          "recordPhase"
          "setupPhase"
        ];
      };
      actual =
        let
          unitReconciler =
            mode:
            (unitConfig {
              "/srv/a.json" = {
                systemdService = "app";
                inherit mode;
                settings.a = 1;
              };
            }).environment.managed.reconcilers.managedJson."/srv/a.json";
        in
        lib.mapAttrs (_: drv: builtins.attrNames drv.safetyPhases) {
          darwin = t.reconcilerOf { };
          domain = t.reconcilerOf { cfprefsdDomain = "com.example.app"; };
          activation = unitReconciler "activation";
          startPath = unitReconciler "startPath";
        };
    }
    {
      name = "a derivation fails the build: `reconciler` takes a function";
      expected = false;
      actual = (builtins.tryEval (hmReconciler { reconciler = hmReconciler { }; }).drvPath).success;
    }
    {
      name = "a function that changes where the entry lives fails the build, naming each attribute, for an inactive entry too";
      expected = {
        home = "`target`";
        domain = "`target`";
        directory = "`baseLinkPath`";
        nixos = "`unit`";
        activation = "`target`, `unit`, `startPath`, `baseKey`, `baseLinkPath`";
        startPath = "`startPath`, `baseKey`";
        inactive = "`baseKey`";
        inactiveHome = "`baseLinkPath`";
        same = null;
      };
      actual =
        let
          # What the one refusal among `config`'s failed assertions names.
          named =
            config:
            lib.findFirst (names: names != null) null (
              map (
                message:
                lib.mapNullable builtins.head (
                  builtins.match ".*\\.reconciler changes (`[^\n]*`), which\n.*" message
                )
              ) (failedAssertions config)
            );
          home =
            option: entry: changes:
            named (hmConfig {
              ${option}.a = entry // {
                reconciler = _: changes;
              };
            });
          nixos =
            entry: changes:
            named (unitConfig {
              "/srv/a.json" = {
                settings.a = 1;
                reconciler = _: changes;
              }
              // entry;
            });
          all = {
            target = "/srv/b.json";
            unit = "other";
            startPath = true;
            baseKey = "other";
            baseLinkPath = "json/other";
          };
        in
        {
          home = home "managedJson" { settings.a = 1; } { target = "/home/probe/b"; };
          domain = home "managedPlist" {
            settings.a = 1;
            cfprefsdDomain = "com.example.app";
          } { target = "com.example.other"; };
          directory = home "managedDirectory" { source = pkgs.emptyDirectory; } {
            baseLinkPath = "directory/other";
          };
          nixos = nixos { } { unit = "app"; };
          activation = nixos { systemdService = "app"; } all;
          startPath =
            nixos
              {
                systemdService = "app";
                mode = "startPath";
              }
              {
                inherit (all) baseKey;
                startPath = false;
              };
          inactive = nixos {
            systemdService = "app";
            settings = { };
          } { inherit (all) baseKey; };
          inactiveHome = home "managedJson" { settings = { }; } { baseLinkPath = "json/other"; };
          same = nixos { systemdService = "app"; } {
            target = "/srv/a.json";
            unit = "app";
            postGraft = "info merged";
          };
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
    {
      name = "`--decode` in `args` is refused, since a reconciler passes it";
      expected = true;
      actual = lib.any (lib.hasInfix "holds `--decode`, which") (
        failedAssertions (hmConfig {
          managedJson."app.json" = {
            settings.a = 1;
            args = [ "--decode=/bin/cat" ];
          };
        })
      );
    }
  ];
}
