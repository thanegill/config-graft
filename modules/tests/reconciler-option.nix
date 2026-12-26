# An entry's `decode`, `encode`, `preGraft`, `postGraft` and `onChange` options,
# and its `reconciler` on top of them: how the module applies it (a function over the
# module's reconciler, a start-path entry's included, one definition only), the
# changes it refuses, the variables table in docs/reconciler.md, and `args`
# refusing what the reconciler passes; then
# `reconcilerOptionRun`, which runs a gzipped entry with hooks, an override of
# them, an override's `configGraftArgs`, an `args`
# element holding a comma, and a dry run of overrides that replace phases, through
# the generated snippet and the real binary; and `onChangeRun`, which finds what
# counts as a change on each kind of entry. The reconciler's own examples run
# without the modules (reconciler/tests/).
{ t }:
let
  inherit (t)
    directoryReconcile
    domainEntry
    domainScript
    entry
    failedAssertions
    fileReconcile
    hmConfig
    lib
    package
    pkgs
    scenario
    unitConfig
    whileRunning
    ;

  gzipPrograms = (import ../../reconciler/tests/decode-encode.nix { inherit lib pkgs; }).gzip;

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
        unset DRY_RUN

        echo '{"app": 1}' | gzip -n > packed.json.gz
        {
        ${reconcilerScript "json" "packed.json.gz" (
          gzipPrograms
          // {
            settings.a = 1;
            preGraft = ''
              cp -- "$target" before.gz
            '';
            postGraft = ''
              gzip -dc "$target" >after.json
            '';
            reconciler = old: {
              runtimeInputs = old.runtimeInputs ++ [ pkgs.gzip ];
              encodePhase = old.encodePhase + ''
                echo "encoded $target" >&2
              '';
              postGraft = old.postGraft + ''
                info "Merged $target"
              '';
            };
          }
        )}
        } > packed.log 2>&1
        [ "$(gzip -dc before.gz)" = '{"app": 1}' ] || fail "preGraft did not run before the graft"
        [ "$(jq -cS . after.json)" = '{"a":1,"app":1}' ] || fail "postGraft did not run after the graft"
        grep -q '^encoded /.*/packed.json.gz$' packed.log && grep -q 'Merged packed.json.gz' packed.log \
          || fail "reconciler did not apply on top of encode and postGraft: $(cat packed.log)"

        if (
          ${reconcilerScript "json" "failed.json" {
            settings.a = 1;
            postGraft = "false";
          }}
        ); then
          fail "a failing postGraft did not fail the entry"
        fi

        echo "reconciler option ok" > $out
      '';

  # `onChange` on a file, a domain and a tree, through the generated snippet and
  # the real binary: it runs once the target holds the merge, not when the target
  # has the merge's values already, whatever their layout, and for a tree when only
  # a mode changes. A dry run says that it would run, and runs nothing.
  onChangeRun =
    let
      onChange = held: ''
        ${held}
        echo "$format" >>changes
      '';
      scripts = lib.mapAttrs (name: scenario "on-change-${name}") {
        json = fileReconcile {
          inherit lib pkgs;
          format.name = "json";
          entry = entry {
            inherit package;
            format = pkgs.formats.json { };
            settings.a = 1;
            onChange = onChange "jq -e .a app.json >/dev/null";
          };
          target = "app.json";
          honourDryRun = true;
        };
        plist = domainScript (domainEntry // { onChange = onChange "[[ -e $STUB_DIR/imported.plist ]]"; });
        directory = directoryReconcile {
          inherit lib pkgs;
          entry = {
            inherit package;
            onChange = onChange "[[ -x tree/bin ]]";
            source = pkgs.writeTextFile {
              name = "on-change-tree";
              text = "managed";
              executable = true;
              destination = "/bin";
            };
            manageRoot = false;
            noOwner = true;
            xattrs = "none";
            whileRunning = whileRunning { };
          };
          target = "tree";
        };
      };
    in
    pkgs.runCommand "config-graft-module-on-change"
      {
        nativeBuildInputs = [
          pkgs.jq
          pkgs.libplist
        ];
      }
      ''
        export STRICT=1 STUB_DIR=$PWD STUB_LOG=$PWD/log STUB_EXPORT=existing
        fail() { echo "$1"; cat out; exit 1; }
        # Runs the `$1` entry, whose onChange must have run (`$2` is its name) or not.
        expect() {
          : >changes
          "$1" >out 2>&1 || fail "$3 failed"
          [ "$(cat changes)" = "$2" ] || fail "$3: onChange ran for '$(cat changes)'"
        }

        echo '{"app": true}' >app.json
        DRY_RUN=1 expect ${scripts.json} "" "a dry run"
        grep -q 'Would run onChange for app.json' out || fail "a dry run did not say onChange would run"
        [ "$(cat app.json)" = '{"app": true}' ] || fail "a dry run wrote"
        expect ${scripts.json} json "a merge that adds a key"
        jq -c . app.json >compact.json && cp compact.json app.json
        expect ${scripts.json} "" "a merge of equal values"
        cmp -s compact.json app.json || fail "a merge of equal values wrote"
        DRY_RUN=1 expect ${scripts.json} "" "a dry run of equal values"
        ! grep -q onChange out || fail "a dry run said onChange would run"

        echo '<plist version="1.0"><dict><key>appOwned</key><true/></dict></plist>' >existing.xml
        plistutil -f bin -i existing.xml -o existing.plist
        expect ${scripts.plist} plist "a domain that lacks a key"
        mv imported.plist existing.plist
        expect ${scripts.plist} "" "a domain that has every key"
        [ ! -e imported.plist ] || fail "an unchanged domain was imported"

        mkdir tree
        expect ${scripts.directory} directory "a tree that lacks a file"
        expect ${scripts.directory} "" "a tree that has every file"
        chmod a-x tree/bin
        expect ${scripts.directory} directory "a tree whose file lost its mode"
        echo "onChange ok" >$out
      '';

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
    gzipPrograms
    reconcilerOptionRun
    onChangeRun
    hmReconciler
    ;

  cases = [
    {
      name = "a function reconciler is applied to the module's, which keeps the entry's attributes and options";
      expected = {
        target = "/home/probe/app.json";
        format = "json";
        decodePhase = gzipPrograms.decode;
        encodePhase = gzipPrograms.encode + "true\n";
        preGraft = "info before\n";
        postGraft = "info after";
      };
      actual = {
        inherit
          (hmReconciler (
            gzipPrograms
            // {
              preGraft = "info before";
              postGraft = "info after";
              reconciler = old: {
                encodePhase = old.encodePhase + "true\n";
                preGraft = old.preGraft + "\n";
              };
            }
          ))
          target
          format
          decodePhase
          encodePhase
          preGraft
          postGraft
          ;
      };
    }
    {
      name = "two files that set `decode` differently fail the build, and their `postGraft`s both run";
      expected = {
        decode = false;
        postGraft = "info one\ninfo two";
      };
      actual =
        let
          both =
            one: two:
            (hmConfig (_: {
              imports = [
                {
                  home.managedJson."app.json" = one // {
                    settings.a = 1;
                  };
                }
                { home.managedJson."app.json" = two; }
              ];
            })).home.managed.reconcilers.managedJson."app.json";
        in
        {
          decode =
            (builtins.tryEval (both gzipPrograms (gzipPrograms // { decode = "cat"; })).drvPath).success;
          inherit (both { postGraft = "info one"; } { postGraft = "info two"; }) postGraft;
        };
    }
    {
      name = "`decode` and `encode`, set as options or in `reconciler`, are refused where a graft passes none";
      expected = {
        domain = true;
        domainReconciler = true;
        directoryReconciler = true;
        directory = false;
        file = false;
      };
      actual =
        let
          refused =
            option: entry:
            lib.any (lib.hasInfix "sets `decode` or `encode`") (
              failedAssertions (hmConfig {
                ${option}.a = entry;
              })
            );
          domain = {
            settings.a = 1;
            cfprefsdDomain = "com.example.app";
          };
          directory.source = pkgs.emptyDirectory;
          reconciler = _: { encodePhase = "true"; };
        in
        {
          domain = refused "managedPlist" (domain // { inherit (gzipPrograms) decode encode; });
          domainReconciler = refused "managedPlist" (domain // { inherit reconciler; });
          directoryReconciler = refused "managedDirectory" (directory // { inherit reconciler; });
          directory =
            (builtins.tryEval (refused "managedDirectory" (directory // { encode = "true"; }))).success;
          file = refused "managedJson" (gzipPrograms // { settings.a = 1; });
        };
    }
    {
      name = "`preGraft`, `postGraft` and `onChange` are on a domain and a directory entry too";
      expected = {
        managedPlist = [
          "info before"
          "info after"
          "info changed"
        ];
        managedDirectory = [
          "info before"
          "info after"
          "info changed"
        ];
      };
      actual =
        lib.mapAttrs
          (
            option: entry:
            let
              reconciler =
                (hmConfig {
                  ${option}.a = entry // {
                    preGraft = "info before";
                    postGraft = "info after";
                    onChange = "info changed";
                  };
                }).home.managed.reconcilers.${option}.a;
            in
            [
              reconciler.preGraft
              reconciler.postGraft
              reconciler.onChange
            ]
          )
          {
            managedPlist = {
              settings.a = 1;
              cfprefsdDomain = "com.example.app";
            };
            managedDirectory.source = pkgs.emptyDirectory;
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
        activation = "`target`, `unit`, `startPath`, `baseKey`, `baseLinkPath`, `basePath`";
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
            basePath = "/srv/.other";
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
