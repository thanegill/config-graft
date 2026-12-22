# An entry's `reconciler` option: how the module applies it (a function over
# the module's reconciler, a start-path entry's included, a finished derivation
# in its place, one definition only), the warning for a phase it replaces, the
# variables table in docs/reconciler.md, and `args` refusing what the reconciler
# passes; then `reconcilerOptionRun`, which runs an override's
# `configGraftArgs`, an `args` element holding a comma and a finished
# reconciler through the generated snippet and the real binary. The
# reconciler's own examples run without the modules (reconciler/tests/).
{ t }:
let
  inherit (t)
    entry
    failedAssertions
    fileReconcile
    hmConfig
    lib
    mkReconciler
    package
    pkgs
    unitConfig
    ;
  inherit (t.configGraftLib.reconciler) mkSystemdReconciler mkStartPathReconciler;

  gzipReconciler = (import ../../reconciler/tests/decode-encode.nix { inherit pkgs; }).gzip;

  # A finished reconciler, which replaces the module's and runs as it is.
  finishedReconciler = mkReconciler {
    name = "config-graft-reconciler-finished";
    format = "json";
    target = "finished.json";
    desired = pkgs.writeText "finished.json" ''{"finished": true}'';
  };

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

        ${reconcilerScript "json" "finished.json" {
          settings.a = 1;
          reconciler = finishedReconciler;
        }}
        [ "$(jq -c . finished.json)" = '{"finished":true}' ] \
          || fail "the finished reconciler did not run alone: $(cat finished.json)"
        rm finished.json

        export DRY_RUN=1
        ${lib.concatMapStrings
          (
            reconciler:
            fileReconcile {
              inherit lib pkgs;
              format.name = "json";
              target = "finished.json";
              entry = entry {
                inherit package reconciler;
                format = pkgs.formats.json { };
                settings.a = 1;
              };
              honourDryRun = true;
            }
            + ''
              [ ! -e finished.json ] || fail "home-manager's dry run wrote: $(cat finished.json)"
            ''
          )
          [
            finishedReconciler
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

  # The failed assertions of a NixOS entry tied to the service `app`, in `mode`,
  # whose `reconciler` is a finished one.
  unitRefusals =
    mode: reconciler:
    failedAssertions (unitConfig {
      "/srv/a.json" = {
        systemdService = "app";
        inherit mode reconciler;
        settings.a = 1;
      };
    });

  # What a finished reconciler for that entry takes.
  unitReconcilerArgs = {
    systemd = pkgs.hello;
    escapeSystemdExecArgs = lib.escapeShellArgs;
    baseRoot = "gcroots";
    baseLinkPath = "json/srv-a.json";
    baseKey = "srv-a.json";
    unit = "app";
    credentialId = "config-graft-json-app";
    basePath = "/srv/.a.json.config-graft-base";
    format = "json";
    target = "/srv/a.json";
    desired = pkgs.writeText "a.json" "{}";
  };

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
    finishedReconciler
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
      name = "a finished reconciler replaces the module's";
      expected = finishedReconciler.drvPath;
      actual = (hmReconciler { reconciler = finishedReconciler; }).drvPath;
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
      name = "a derivation that is no reconciler fails the build";
      expected = false;
      actual = (builtins.tryEval (hmReconciler { reconciler = pkgs.hello; }).drvPath).success;
    }
    {
      name = "a reconciler for another target fails the build, finished or a function's, naming both";
      expected = {
        home = true;
        nixos = true;
        function = true;
        same = [ ];
      };
      actual =
        let
          refused = lib.any (
            message: lib.hasInfix "`finished.json`" message && lib.hasInfix "a.json`" message
          );
          reconciler = finishedReconciler;
          home =
            target:
            failedAssertions (hmConfig {
              managedJson.${target} = {
                settings.a = 1;
                inherit reconciler;
              };
            });
        in
        {
          home = refused (home "a.json");
          nixos = refused (
            failedAssertions (unitConfig {
              "/srv/a.json" = {
                settings.a = 1;
                inherit reconciler;
              };
            })
          );
          function = refused (
            failedAssertions (hmConfig {
              managedJson."a.json" = {
                settings.a = 1;
                reconciler = _: { target = "finished.json"; };
              };
            })
          );
          same = failedAssertions (hmConfig {
            managedJson."a.json" = {
              settings.a = 1;
              reconciler = finishedReconciler.overrideAttrs { target = "/home/probe/a.json"; };
            };
          });
        };
    }
    {
      name = "a finished reconciler that knows nothing of the entry's service, or of its start path, fails the build, naming the builder";
      expected = {
        plain = [ "mkSystemdReconciler" ];
        plainStartPath = [ "mkStartPathReconciler" ];
        activationInStartPath = [ "mkStartPathReconciler" ];
        startPathInActivation = [ "mkSystemdReconciler" ];
        otherUnit = [ "mkSystemdReconciler" ];
        otherUnitByFunction = [ "Leave `unit` and `startPath`" ];
        startPathByFunction = [ "Leave `unit` and `startPath`" ];
        activation = [ ];
        startPath = [ ];
      };
      actual =
        let
          named =
            messages:
            map (
              message:
              lib.findFirst (advice: lib.hasInfix advice message) message [
                "mkSystemdReconciler"
                "mkStartPathReconciler"
                "Leave `unit` and `startPath`"
              ]
            ) messages;
          plain = mkReconciler {
            format = "json";
            target = "/srv/a.json";
            desired = pkgs.writeText "a.json" "{}";
          };
          activation = mkSystemdReconciler unitReconcilerArgs;
          startPath = mkStartPathReconciler unitReconcilerArgs;
        in
        {
          plain = named (unitRefusals "activation" plain);
          plainStartPath = named (unitRefusals "startPath" plain);
          activationInStartPath = named (unitRefusals "startPath" activation);
          startPathInActivation = named (unitRefusals "activation" startPath);
          otherUnit = named (unitRefusals "activation" (activation.overrideAttrs { unit = "other"; }));
          otherUnitByFunction = named (
            unitRefusals "activation" (_: {
              unit = "other";
            })
          );
          startPathByFunction = named (
            unitRefusals "activation" (_: {
              startPath = true;
            })
          );
          activation = unitRefusals "activation" activation;
          startPath = unitRefusals "startPath" startPath;
        };
    }
    {
      # The sweep would delete a link the entry is not known by. An activation
      # entry's reconciler is handed the entry's own link, whatever it holds.
      name = "a start-path reconciler that keeps BASE elsewhere fails the build, naming both links";
      expected = {
        baseRoot = [ "`elsewhere/json/srv-a.json`" ];
        baseLinkPath = [ "`gcroots/json/other`" ];
        function = [ "`gcroots/json/other`" ];
        activation = [ ];
      };
      actual =
        let
          named =
            messages:
            map (
              message:
              lib.findFirst (link: lib.hasInfix link message && lib.hasInfix "`gcroots/json/srv-a.json`" message)
                message
                [
                  "`elsewhere/json/srv-a.json`"
                  "`gcroots/json/other`"
                ]
            ) messages;
          startPath = change: mkStartPathReconciler (unitReconcilerArgs // change);
        in
        {
          baseRoot = named (
            unitRefusals "startPath" (startPath {
              baseRoot = "elsewhere";
            })
          );
          baseLinkPath = named (
            unitRefusals "startPath" (startPath {
              baseLinkPath = "json/other";
            })
          );
          function = named (
            unitRefusals "startPath" (_: {
              baseLinkPath = "json/other";
            })
          );
          activation = unitRefusals "activation" (
            mkSystemdReconciler (unitReconcilerArgs // { baseRoot = "elsewhere"; })
          );
        };
    }
    {
      # Two drop-ins of one name on a service, and systemd would read only the first.
      name = "a service's reconciler under another entry's `baseKey` fails the build, naming the entry's";
      expected = {
        activation = [ "`baseKey = \"srv-a.json\"`" ];
        startPath = [ "`baseKey = \"srv-a.json\"`" ];
        function = [ "`baseKey = \"srv-a.json\"`" ];
        clash = [ "`baseKey = \"srv-b.json\"`" ];
        inactive = [ "`baseKey = \"srv-b.json\"`" ];
        escaped = [ "`baseKey = \"srv-my\\\\x20app.json\"`" ];
        same = [ ];
      };
      actual =
        let
          named = map (
            message:
            lib.findFirst (key: lib.hasInfix key message) message [
              "`baseKey = \"srv-a.json\"`"
              "`baseKey = \"srv-b.json\"`"
              "`baseKey = \"srv-my\\\\x20app.json\"`"
            ]
          );
          other = unitReconcilerArgs // {
            baseKey = "other";
          };
          # Two entries of one service, each with a finished reconciler for
          # `srv-a.json`'s key.
          both =
            change:
            named (
              failedAssertions (
                unitConfig (
                  lib.genAttrs [ "/srv/a.json" "/srv/b.json" ] (target: {
                    systemdService = "app";
                    mode = "startPath";
                    settings.a = 1;
                    reconciler = mkStartPathReconciler (
                      unitReconcilerArgs
                      // {
                        inherit target;
                        baseLinkPath = "json/srv-${baseNameOf target}";
                        basePath = "${target}.base";
                      }
                      // lib.optionalAttrs (target == "/srv/b.json") change
                    );
                  })
                )
              )
            );
        in
        {
          activation = named (unitRefusals "activation" (mkSystemdReconciler other));
          startPath = named (unitRefusals "startPath" (mkStartPathReconciler other));
          function = named (
            unitRefusals "activation" (_: {
              baseKey = "other";
            })
          );
          clash = both { };
          inactive = both { active = false; };
          escaped = named (
            failedAssertions (unitConfig {
              "/srv/my app.json" = {
                systemdService = "app";
                settings.a = 1;
                reconciler = mkSystemdReconciler (unitReconcilerArgs // { target = "/srv/my app.json"; });
              };
            })
          );
          same = both { baseKey = "srv-b.json"; };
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
