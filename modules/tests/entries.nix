# Every entry: targets, names and their BASE paths, `source`, the module's
# package every entry runs, and options an entry may read without recursing.
{ t }:
let
  inherit (t)
    assertionFailures
    configGraftLib
    directoryReconcile
    entry
    failedAssertions
    fileReconcile
    hmConfig
    homeBaseLinks
    lib
    nixosConfig
    pkgs
    plistEntryType
    systemActivation
    systemConfig
    whileRunning
    ;

  # An entry whose name holds characters a store path cannot (a space here): its
  # DESIRED must still build, even from a `format` whose generator calls
  # `builtins.toFile`, which refuses such a name where stdenv would sanitize it,
  # and both platforms must quote its BASE path as the activation reads it.
  spacedSystem = systemConfig {
    managedJson."/Library/Application Support/x.json".settings.a = 1;
    managedJson."/etc/a/b.json".settings.a = 1;
    managedJson."/etc/a-b.json".settings.a = 2;
  };

  spacedHome = hmConfig {
    managedJson."Library/Application Support/x.json" = {
      settings.a = 1;
      format = {
        inherit (pkgs.formats.json { }) type;
        generate = name: value: builtins.toFile name (builtins.toJSON value);
      };
    };
  };

  spacedNameRun =
    pkgs.runCommand "config-graft-module-spaced-name" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        (
          out=$PWD/toplevel
          mkdir -p "$out"
          ${spacedSystem.system.systemBuilderCommands}
        )
        link='toplevel/config-graft/managed-json/Library-Application\x20Support-x.json'
        [ "$(jq -c . "$link")" = '{"a":1}' ] || { echo "the system BASE was not linked at $link"; ls -R toplevel; exit 1; }
        [ "$(jq -c . toplevel/config-graft/managed-json/etc-a-b.json)" = '{"a":1}' ] \
          && [ "$(jq -c . 'toplevel/config-graft/managed-json/etc-a\x2db.json')" = '{"a":2}' ] \
          || { echo "a/b.json and a-b.json do not have their own BASE"; ls -R toplevel; exit 1; }
        grep -qF "_prev=\"\$_prevRoot\"/'config-graft/managed-json/Library-Application\x20Support-x.json'" \
          ${spacedSystem.system.activationScripts.config-graft} \
          || { echo "the activation reads BASE from another path"; exit 1; }
        [ "$(jq -c . ${
          (homeBaseLinks spacedHome)."managed-json/Library-Application\\x20Support-x.json"
        })" = '{"a":1}' ] || { echo "the home-manager DESIRED is wrong"; exit 1; }
        grep -qF "\"\$oldGenPath/home-files\"/'.local/state/config-graft/base/managed-json/Library-Application\x20Support-x.json'" \
          ${pkgs.writeText "spaced-home-activation" spacedHome.home.activation.managedJson.data} \
          || { echo "home-manager reads BASE from another path"; exit 1; }
        echo "spaced entry name ok" > $out
      '';

  # A `source` inside the store whose path holds a space: every place the generated
  # shell names it must quote it, or the path splits into two words.
  spacedSource = pkgs.writeTextDir "my config/app.json" ''{"a": 1}'';
  spacedSourceFile = "${spacedSource}/my config/app.json";
  spacedSourceTree = "${spacedSource}/my config";

  spacedSourceSystem = systemConfig {
    managedJson."/etc/app.json".source = spacedSourceFile;
    managedDirectory."/srv/tree".source = spacedSourceTree;
  };

  spacedSourceRun =
    pkgs.runCommand "config-graft-module-spaced-source" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        run() { "$@"; }
        _i() { :; }
        _prev=""
        ${fileReconcile {
          inherit lib pkgs;
          format.name = "json";
          entry = entry {
            source = spacedSourceFile;
          };
          desired = spacedSourceFile;
          target = "file.json";
        }}
        [ "$(jq -c . file.json)" = '{"a":1}' ] || { echo "the file entry was not reconciled"; exit 1; }
        ${directoryReconcile {
          inherit lib pkgs;
          entry = {
            source = spacedSourceTree;
            manageRoot = false;
            noOwner = true;
            xattrs = "none";
            whileRunning = whileRunning { };
          };
          target = "tree";
        }}
        [ "$(jq -c . tree/app.json)" = '{"a":1}' ] || { echo "the directory entry was not reconciled"; exit 1; }
        (
          out=$PWD/toplevel
          mkdir -p "$out"
          ${spacedSourceSystem.system.systemBuilderCommands}
        )
        [ "$(jq -c . toplevel/config-graft/managed-json/etc-app.json)" = '{"a":1}' ] \
          && [ "$(jq -c . toplevel/config-graft/managed-directory/srv-tree/app.json)" = '{"a":1}' ] \
          || { echo "the system BASE paths were not linked"; ls -lR toplevel; exit 1; }
        echo "spaced source ok" > $out
      '';

  # Whether an entry of `type` holding `fields` evaluates.
  entryEvaluates =
    type: fields:
    (builtins.tryEval
      (lib.evalModules {
        modules = [
          { options.entries = lib.mkOption { inherit type; }; }
          { entries.probe = fields; }
        ];
      }).config.entries.probe.target
    ).success;

  # The same entry without and with `package`, no longer one of its options.
  takesPackage = type: fields: {
    without = entryEvaluates type fields;
    withPackage = entryEvaluates type (fields // { package = pkgs.hello; });
  };

  # Whether an entry of `type` takes `source` as its value, or its type refuses it.
  sourceAccepted =
    type: source:
    (builtins.tryEval
      (lib.evalModules {
        modules = [
          { options.entries = lib.mkOption { inherit type; }; }
          { entries.probe.source = source; }
        ];
      }).config.entries.probe.source
    ).success;

  directoryEntryType = configGraftLib.directoryEntryType {
    inherit lib pkgs;
    targetOption = lib.mkOption { type = lib.types.str; };
    sourceDescription = "test";
    noOwnerDefault = false;
  };
in
{
  inherit
    directoryEntryType
    sourceAccepted
    takesPackage
    spacedSystem
    spacedHome
    spacedNameRun
    spacedSource
    spacedSourceFile
    spacedSourceTree
    spacedSourceSystem
    spacedSourceRun
    ;

  cases = [
    {
      name = "a target that home.file or environment.etc also manages is refused";
      expected = {
        home = [
          "app.json"
          "moved.json"
          "tree"
        ];
        homeFiles = [
          "`home.file.\"app.json\"`"
          "`home.file.moved`"
          "`home.file.tree`"
        ];
        system = [
          "/etc/app.json"
          "/etc/tree"
        ];
      };
      actual =
        let
          overlapMessages = config: builtins.filter (lib.hasInfix "both manage") (failedAssertions config);
          overlaps =
            config:
            lib.sort lib.lessThan (
              map (
                message: builtins.head (lib.splitString "`" (lib.last (lib.splitString "both manage `" message)))
              ) (overlapMessages config)
            );
          home = hmConfig {
            file."app.json".text = "{}";
            file.tree.source = "/source";
            managedJson."app.json".settings.a = 1;
            managedJson."own.json".settings.a = 1;
            managedJson."idle.json".settings = { };
            file."idle.json".text = "{}";
            managedDirectory.tree.source = pkgs.emptyDirectory;
            file.moved = {
              target = "moved.json";
              text = "{}";
            };
            managedJson."moved.json".settings.a = 1;
            file."away.json" = {
              target = "elsewhere.json";
              text = "{}";
            };
            managedJson."away.json".settings.a = 1;
            file."off.json" = {
              enable = false;
              text = "{}";
            };
            managedJson."off.json".settings.a = 1;
          };
        in
        {
          home = overlaps home;
          homeFiles = lib.sort lib.lessThan (
            map (message: builtins.head (lib.splitString " and a config-graft" message)) (overlapMessages home)
          );
          system = overlaps (systemConfig {
            etc.app.target = "app.json";
            etc.tree.target = "tree";
            managedJson."/etc/app.json".settings.a = 1;
            managedJson."/etc/own.json".settings.a = 1;
            managedJson."/etc/idle.json".settings = { };
            etc.idle.target = "idle.json";
            managedDirectory."/etc/tree".source = pkgs.emptyDirectory;
          });
        };
    }
    {
      name = "a home-manager target under $HOME is taken relative to it, and one outside is refused";
      expected = {
        target = true;
        overlap = [ "`home.file.\".config/abs.json\"`" ];
        outside = [
          "home.managedDirectory.\"/srv/tree\""
          "home.managedJson.\"/etc/app.json\""
        ];
      };
      actual =
        let
          home = hmConfig {
            managedJson."/home/probe/.config/abs.json".settings.a = 1;
            file.".config/abs.json".text = "{}";
            managedJson."/etc/app.json".settings.a = 1;
            managedDirectory."/srv/tree".source = pkgs.emptyDirectory;
            managedPlist."/Library/Preferences/com.example.app.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
          };
          failed = failedAssertions home;
        in
        {
          target = lib.hasInfix "_target=/home/probe/.config/abs.json\n" home.home.activation.managedJson.data;
          overlap = map (message: builtins.head (lib.splitString " and a config-graft" message)) (
            builtins.filter (lib.hasInfix "both manage") failed
          );
          outside = lib.sort lib.lessThan (
            map (message: builtins.head (lib.splitString ".target is" message)) (
              builtins.filter (lib.hasInfix "outside the home") failed
            )
          );
        };
    }
    {
      name = "two entries with one target or cfprefsd domain are refused, across formats";
      expected = {
        home = [
          "home.managedJson.\"app.json\" and home.managedYaml.\"moved\" reconcile the same target `app.json`"
          "home.managedJson.\"tree\" and home.managedDirectory.\"tree\" reconcile the same target `tree`"
          "home.managedPlist.\"a.plist\" and home.managedPlist.\"b.plist\" reconcile the same cfprefsd domain `com.example.app`"
        ];
        system = [
          "environment.managedJson.\"/etc/app.json\" and environment.managedToml.\"/etc/other.toml\" reconcile the same target `/etc/app.json`"
          "environment.managedPlist.\"/Library/Preferences/a.plist\" and environment.managedPlist.\"/Library/Preferences/b.plist\" reconcile the same cfprefsd domain `/Library/Preferences/com.example.app`"
        ];
      };
      actual =
        let
          shared =
            config:
            lib.sort lib.lessThan (
              map (
                message: builtins.head (lib.splitString "," (builtins.replaceStrings [ "\n" ] [ " " ] message))
              ) (builtins.filter (lib.hasInfix "reconcile the same") (failedAssertions config))
            );
        in
        {
          home = shared (hmConfig {
            managedJson."app.json".settings.a = 1;
            managedYaml.moved = {
              target = "/home/probe/app.json";
              settings.a = 1;
            };
            managedJson.tree.settings.a = 1;
            managedDirectory.tree.source = pkgs.emptyDirectory;
            managedJson."own.json".settings.a = 1;
            managedToml.idle = {
              target = "app.json";
              settings = { };
            };
            managedPlist."a.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
            managedPlist."b.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
            managedPlist."c.plist" = {
              cfprefsdDomain = "com.example.other";
              settings.a = 1;
            };
          });
          system = shared (systemConfig {
            managedJson."/etc/app.json".settings.a = 1;
            managedToml."/etc/other.toml" = {
              target = "/etc/app.json";
              settings.a = 1;
            };
            managedJson."/etc/own.json".settings.a = 1;
            managedPlist."/Library/Preferences/a.plist" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
            managedPlist."/Library/Preferences/b.plist" = {
              cfprefsdDomain = "/Library/Preferences/com.example.app";
              settings.a = 1;
            };
          });
        };
    }
    {
      name = "home-manager gives a/b.json and a-b.json their own BASE";
      expected = [
        "managed-json/a-b.json"
        "managed-json/a\\x2db.json"
      ];
      actual = builtins.attrNames (
        homeBaseLinks (hmConfig {
          managedJson."a/b.json".settings.a = 1;
          managedJson."a-b.json".settings.a = 1;
        })
      );
    }
    {
      name = "two entries that are one path once simplified are refused, on both platforms";
      expected = [
        1
        1
      ];
      actual = [
        (builtins.length (
          builtins.filter (lib.hasInfix "share\nthe BASE path") (
            failedAssertions (hmConfig {
              managedJson."a.json".settings.a = 1;
              managedJson."./a.json".settings.a = 2;
              managedJson."a-b.json".settings.a = 1;
            })
          )
        ))
        (builtins.length (
          builtins.filter (lib.hasInfix "share\nthe BASE path") (
            failedAssertions (systemConfig {
              managedDirectory."/srv/tree".source = pkgs.emptyDirectory;
              managedDirectory."/srv//tree".source = pkgs.emptyDirectory;
            })
          )
        ))
      ];
    }
    {
      # `tryEval` cannot read the message, only that evaluation stops.
      name = "an entry name with a `..` that cannot be resolved is refused";
      expected = false;
      actual =
        (builtins.tryEval (
          builtins.attrNames (
            homeBaseLinks (hmConfig {
              managedJson."a/../b.json".settings.a = 1;
            })
          )
        )).success;
    }
    {
      name = "a relative system target is rejected, and a domain entry's ignored one is not";
      expected = 2;
      actual = builtins.length (
        builtins.filter (lib.hasInfix ".target is `") (
          failedAssertions (systemConfig {
            managedJson."etc/app.json".settings.a = 1;
            managedDirectory."srv/tree".source = pkgs.emptyDirectory;
            managedJson."/etc/ok.json".settings.a = 1;
            managedPlist."com.example.app" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
            };
          })
        )
      );
    }
    {
      # A path literal outside the store is what a non-flake configuration passes;
      # interpolating it copies it in, so the type must take it.
      name = "a source outside the store is refused, and a path literal or store path is not";
      expected = {
        file = [
          true
          true
          true
          false
        ];
        directory = [
          true
          true
          true
          false
        ];
      };
      actual =
        let
          candidates = [
            /home/me/app.json
            spacedSource
            spacedSourceFile
            "/home/me/My Configs/app.json"
          ];
        in
        {
          file = map (sourceAccepted plistEntryType) candidates;
          directory = map (sourceAccepted directoryEntryType) candidates;
        };
    }
    {
      name = "settings and source together are rejected";
      expected = 1;
      actual = builtins.length (assertionFailures {
        entries.probe = {
          settings.a = 1;
          source = "/prebuilt.plist";
        };
      });
    }
    {
      name = "an entry takes no package of its own";
      expected = rec {
        file = {
          without = true;
          withPackage = false;
        };
        directory = file;
      };
      actual = {
        file = takesPackage plistEntryType {
          target = "/probe.plist";
          settings.a = 1;
        };
        directory = takesPackage directoryEntryType {
          target = "/probe";
          source = ./golden-source.json;
        };
      };
    }
    {
      name = "every entry runs the module's package";
      expected = rec {
        home = {
          file = true;
          directory = true;
        };
        system = home;
      };
      actual =
        let
          runs =
            subcommand: script:
            lib.hasInfix (builtins.unsafeDiscardStringContext "${lib.getExe pkgs.hello} ${subcommand} ") script;
          home =
            (hmConfig {
              managed.package = pkgs.hello;
              managedJson."app.json".settings.a = 1;
              managedDirectory."plugins".source = pkgs.emptyDirectory;
            }).home.activation;
          system =
            (systemActivation {
              managed.package = pkgs.hello;
              managedJson."/etc/app.json".settings.a = 1;
              managedDirectory."/etc/plugins".source = pkgs.emptyDirectory;
            }).text;
        in
        {
          home = {
            file = runs "json" home.managedJson.data;
            directory = runs "directory" home.managedDirectory.data;
          };
          system = {
            file = runs "json" system;
            directory = runs "directory" system;
          };
        };
    }
    {
      # `environment.etc` sits outside the module's config condition, which reads
      # every plan's `active` and would recurse through an entry reading it.
      name = "an entry whose source reads environment.etc evaluates, on NixOS and nix-darwin";
      expected = {
        nixos = [
          "app.json"
          "config-graft"
        ];
        darwin = [ "app.json" ];
      };
      actual =
        let
          etcNames =
            moduleConfig:
            builtins.attrNames
              (moduleConfig (
                { config, ... }:
                {
                  environment.etc."app.json".source = pkgs.writeText "app.json" "{}";
                  environment.managedJson."/srv/app.json".source = config.environment.etc."app.json".source;
                }
              )).environment.etc;
        in
        {
          nixos = etcNames nixosConfig;
          darwin = etcNames systemConfig;
        };
    }
    {
      # `home.file`'s names don't depend on which entries are active, which reads
      # every plan's `active` and so each entry's `source` and `settings`.
      name = "an entry whose source or settings reads home.file evaluates";
      expected = {
        source = [ ];
        settings = [ ];
      };
      actual =
        let
          evaluated =
            module:
            let
              config = hmConfig module;
            in
            builtins.deepSeq [
              (builtins.attrNames config.home.file)
              config.home.activation.managedJson.data
              config.home.file.".local/state/config-graft/base".source.drvPath
            ] (failedAssertions config);
        in
        {
          source = evaluated (
            { config, ... }:
            {
              home.file."x".source = pkgs.writeText "x.json" "{}";
              home.managedJson."app.json".source = config.home.file."x".source;
            }
          );
          settings = evaluated (
            { config, ... }:
            {
              home.file."x".text = "x";
              home.managedJson."app.json".settings.a = config.home.file."x".text;
            }
          );
        };
    }
  ];
}
