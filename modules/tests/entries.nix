# Every entry: targets, names and their BASE paths, `source`, the package
# default, and options an entry may read without recursing.
{ t }:
let
  inherit (t)
    assertionFailures
    configGraftLib
    darwinConfig
    directoryReconcile
    entry
    failedAssertions
    fileReconcile
    hmConfig
    homeActivation
    homeBaseLinks
    homeModuleEval
    hostPkgs
    lib
    nixosConfig
    package
    pkgs
    systemActivation
    ;

  # An entry whose name holds characters a store path cannot (a space here): its
  # DESIRED must still build, even from a `format` whose generator calls
  # `builtins.toFile`, which refuses such a name where stdenv would sanitize it,
  # and both platforms must quote its BASE path where the activation names it.
  # `/etc/a/b.json` and `/etc/a-b.json` each have their own.
  spacedSystem = darwinConfig {
    managedJson."/Library/Application Support/x.json" = {
      target = "x.json";
      settings.a = 1;
    };
    managedJson."/etc/a/b.json" = {
      target = "a-slash-b.json";
      settings.a = 1;
    };
    managedJson."/etc/a-b.json" = {
      target = "a-dash-b.json";
      settings.a = 2;
    };
  };

  spacedHome = hmConfig {
    homeDirectory = "home";
    managedJson."Library/Application Support/x.json" = {
      target = "x.json";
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
        ${systemActivation spacedSystem}
        base() { jq -c . "$1/base"; }
        [ "$(base 'gcroots/json/Library-Application\x20Support-x.json')" = '{"a":1}' ] \
          || { echo "the spaced name has no BASE of its own"; ls -R gcroots; exit 1; }
        [ "$(base gcroots/json/etc-a-b.json)" = '{"a":1}' ] \
          && [ "$(base 'gcroots/json/etc-a\x2db.json')" = '{"a":2}' ] \
          || { echo "a/b.json and a-b.json do not have their own BASE"; ls -R gcroots; exit 1; }

        ${homeActivation spacedHome}
        [ "$(base 'state/config-graft/base/json/Library-Application\x20Support-x.json')" = '{"a":1}' ] \
          || { echo "home-manager's spaced name has no BASE of its own"; ls -R state; exit 1; }
        echo "spaced entry name ok" > $out
      '';

  # A `source` inside the store whose path holds a space: every place the generated
  # shell names it must quote it, or the path splits into two words.
  spacedSource = pkgs.writeTextDir "my config/app.json" ''{"a": 1}'';
  spacedSourceFile = "${spacedSource}/my config/app.json";
  spacedSourceTree = "${spacedSource}/my config";

  spacedSourceSystem = darwinConfig {
    managedJson."/etc/app.json" = {
      target = "system.json";
      source = spacedSourceFile;
    };
    managedDirectory."/srv/tree" = {
      target = "system-tree";
      source = spacedSourceTree;
      noOwner = true;
    };
  };

  spacedSourceRun =
    pkgs.runCommand "config-graft-module-spaced-source" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        run() { "$@"; }
        ${fileReconcile {
          inherit lib pkgs;
          format.name = "json";
          entry = entry {
            inherit package;
            source = spacedSourceFile;
          };
          desired = spacedSourceFile;
          target = "file.json";
        }}
        [ "$(jq -c . file.json)" = '{"a":1}' ] || { echo "the file entry was not reconciled"; exit 1; }
        ${directoryReconcile {
          inherit lib pkgs;
          entry = {
            inherit package;
            source = spacedSourceTree;
            manageRoot = false;
            noOwner = true;
            xattrs = "none";
          };
          target = "tree";
        }}
        [ "$(jq -c . tree/app.json)" = '{"a":1}' ] || { echo "the directory entry was not reconciled"; exit 1; }
        ${systemActivation spacedSourceSystem}
        [ "$(jq -c . gcroots/json/etc-app.json/base)" = '{"a":1}' ] \
          && [ "$(jq -c . gcroots/directory/srv-tree/base/app.json)" = '{"a":1}' ] \
          || { echo "a source inside a store path was not recorded"; ls -lR gcroots; exit 1; }
        echo "spaced source ok" > $out
      '';

  # The documented default of an entry's `package` option, as the manual renders it.
  # A plist (`"plist"`) or directory (`"directory"`) entry's option modules under
  # `parent`, evaluated with `definitions`, and the option they declare.
  optionNameOf = kind: if kind == "plist" then "managedPlist" else "managedDirectory";
  evalEntries =
    parent: kind: definitions:
    lib.evalModules {
      modules = [
        { _module.args.pkgs = pkgs; }
        {
          options.${parent}.${optionNameOf kind} = lib.mkOption {
            type = lib.types.attrsOf (lib.types.submodule { });
            default = { };
          };
        }
      ]
      ++ (
        if kind == "plist" then
          [
            (configGraftLib.entryOptions {
              inherit parent;
              defaultPackage = pkgs.hello;
              format = configGraftLib.formats.plist;
              targetOption = lib.mkOption { type = lib.types.str; };
            })
            (configGraftLib.formats.plist.optionsModule {
              inherit parent;
              cfprefsdDescription = "test";
            })
          ]
        else
          [
            (configGraftLib.formats.directory.entryOptions {
              format = configGraftLib.formats.directory;
              inherit parent;
              defaultPackage = pkgs.hello;
              targetOption = lib.mkOption { type = lib.types.str; };
              sourceDescription = "test";
            })
            (configGraftLib.formats.directory.optionsModule {
              inherit parent;
            })
          ]
      )
      ++ [ definitions ];
    };

  packageDefaultText =
    parent: kind:
    ((evalEntries parent kind { }).options.${parent}.${optionNameOf kind}.type.getSubOptions [ ])
    .package.defaultText.text;

  # Whether an entry takes `source` as its value, or its type refuses it.
  sourceAccepted =
    parent: kind: source:
    (builtins.tryEval
      (evalEntries parent kind { ${parent}.${optionNameOf kind}.probe.source = source; })
      .config.${parent}.${optionNameOf kind}.probe.source
    ).success;
in
{
  inherit
    evalEntries
    sourceAccepted
    packageDefaultText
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
          system = overlaps (darwinConfig {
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
          target =
            home.home.managed.reconcilers.managedJson."/home/probe/.config/abs.json".target
            == "/home/probe/.config/abs.json";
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
      name = "an entry runs `managed.package`, or its own `package`, a directory's too";
      expected = {
        home = [
          "hello"
          "figlet"
          "hello"
        ];
        system = [
          "hello"
          "figlet"
          "hello"
        ];
      };
      actual =
        let
          entries = {
            managed.package = pkgs.hello;
            managedJson.a.settings.a = 1;
            managedJson.own = {
              package = pkgs.figlet;
              settings.a = 1;
            };
            managedDirectory.tree.source = pkgs.emptyDirectory;
          };
          runs =
            reconcilers:
            map (drv: lib.getName (builtins.elemAt drv.tools 1)) [
              reconcilers.managedJson.a
              reconcilers.managedJson.own
              reconcilers.managedDirectory.tree
            ];
        in
        {
          home = runs (hmConfig entries).home.managed.reconcilers;
          system = runs (darwinConfig entries).environment.managed.reconcilers;
        };
    }
    {
      name = "two entries with one target or cfprefsd domain are refused, across formats";
      expected = {
        home = [
          "home.managedDirectory.\"tree\" and home.managedJson.\"tree\" reconcile the same target `tree`"
          "home.managedJson.\"app.json\" and home.managedYaml.\"moved\" reconcile the same target `app.json`"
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
              # Ignored, so no clash.
              target = "app.json";
              settings.a = 1;
            };
          });
          system = shared (darwinConfig {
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
        "json/a-b.json"
        "json/a\\x2db.json"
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
            failedAssertions (darwinConfig {
              managedDirectory."/srv/tree".source = pkgs.emptyDirectory;
              managedDirectory."/srv//tree".source = pkgs.emptyDirectory;
            })
          )
        ))
      ];
    }
    {
      # The inactive one's empty file would take the active one's place in what
      # activation runs.
      name = "an inactive entry whose name is an active one's once simplified is refused, on every platform";
      expected = {
        home = 1;
        nixos = 1;
        darwin = 1;
      };
      actual =
        let
          sharing =
            config:
            builtins.length (builtins.filter (lib.hasInfix "share\nthe BASE path") (failedAssertions config));
          managedJson = {
            "/home/probe/a.json" = { };
            "/home/probe/./a.json" = {
              target = "/home/probe/a.json";
              settings.a = 1;
            };
          };
        in
        {
          home = sharing (hmConfig {
            inherit managedJson;
          });
          nixos = sharing (
            nixosConfig (_: {
              environment = { inherit managedJson; };
            })
          );
          darwin = sharing (darwinConfig {
            inherit managedJson;
          });
        };
    }
    {
      name = "two entries whose names differ only in case are refused on Darwin, whose disks usually ignore it";
      expected = {
        darwin = 1;
        linux = 0;
      };
      actual =
        lib.mapAttrs
          (
            _: darwin:
            builtins.length (
              builtins.filter (lib.hasInfix "share\nthe BASE path") (
                failedAssertions
                  (homeModuleEval {
                    pkgs = hostPkgs darwin;
                    self.packages.${(hostPkgs darwin).stdenv.hostPlatform.system}.default = package;
                    modules = [
                      {
                        home.homeDirectory = "/home/probe";
                        home.managedJson."App.json".settings.a = 1;
                        home.managedJson."app.json" = {
                          target = "other.json";
                          settings.a = 1;
                        };
                      }
                    ];
                  }).config
              )
            )
          )
          {
            darwin = true;
            linux = false;
          };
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
          failedAssertions (darwinConfig {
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
          file = map (sourceAccepted "home" "plist") candidates;
          directory = map (sourceAccepted "environment" "directory") candidates;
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
      name = "a home entry documents its package default as the module's";
      expected = "config.home.managed.package";
      actual = packageDefaultText "home" "plist";
    }
    {
      name = "a system entry documents its package default as the module's";
      expected = "config.environment.managed.package";
      actual = packageDefaultText "environment" "plist";
    }
    {
      name = "a home managedDirectory entry documents its package default as the module's";
      expected = "config.home.managed.package";
      actual = packageDefaultText "home" "directory";
    }
    {
      name = "a system managedDirectory entry documents its package default as the module's";
      expected = "config.environment.managed.package";
      actual = packageDefaultText "environment" "directory";
    }
    {
      # The names the modules define in `environment.etc` come from no entry's
      # `source` or `settings`.
      name = "an entry whose source reads environment.etc evaluates, on NixOS and nix-darwin";
      expected = {
        nixos = [
          "app.json"
          "config-graft/start"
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
          darwin = etcNames darwinConfig;
        };
    }
    {
      # The module defines nothing in `home.file`, which would have to come from no
      # entry's `source` or `settings`.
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
              config.home.activation.configGraft.data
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
