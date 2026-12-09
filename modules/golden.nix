# What a fixed set of configurations makes the modules generate, diffed against
# golden.json. See "Tests and examples" in CLAUDE.md for what it records and how
# to regenerate it.
{
  lib,
  pkgs,
  linuxPkgs,
  darwinPkgs,
}:
let
  standIn = hostPkgs: hostPkgs.writeShellScriptBin "config-graft" "exit 1";

  self.packages = {
    x86_64-linux.default = standIn linuxPkgs;
    aarch64-darwin.default = standIn darwinPkgs;
  };

  # Derivations and paths become their store paths, and every string loses its
  # context, so golden.json depends on no build. A path is copied, as an
  # interpolation copies it: `toString` would name it inside this flake's own
  # source, which every commit moves. Multi-line text becomes a list of lines,
  # so a change to golden.json diffs line by line.
  withoutContext =
    value:
    if lib.isDerivation value || builtins.isPath value then
      builtins.unsafeDiscardStringContext "${value}"
    else if builtins.isString value then
      let
        text = builtins.unsafeDiscardStringContext value;
      in
      if lib.hasInfix "\n" text then lib.splitString "\n" text else text
    else if builtins.isList value then
      map withoutContext value
    else if builtins.isAttrs value then
      builtins.mapAttrs (_: withoutContext) value
    else
      value;

  failedAssertions = config: map (a: a.message) (builtins.filter (a: !a.assertion) config.assertions);

  # The `managed*` options the manual shows, without where each is declared,
  # which a move between files changes.
  optionDocs =
    options:
    map
      (
        option:
        removeAttrs option [
          "declarations"
          "loc"
          "visible"
          "internal"
          "readOnly"
        ]
      )
      (
        builtins.filter (option: option.visible != false && !option.internal) (
          lib.optionAttrSetToDocList (lib.filterAttrs (name: _: lib.hasPrefix "managed" name) options)
        )
      );

  sink =
    type: default:
    lib.mkOption {
      inherit type default;
    };

  linkSink =
    extraOptions:
    lib.types.attrsOf (
      lib.types.submodule (
        { name, ... }:
        {
          freeformType = lib.types.attrsOf lib.types.raw;
          options = {
            target = lib.mkOption {
              type = lib.types.str;
              default = name;
            };
          }
          // extraOptions;
        }
      )
    );

  homeLib = lib.extend (
    _: _: {
      hm.dag.entryAfter = after: data: { inherit after data; };
    }
  );

  homeConfig =
    hostPkgs: module:
    homeLib.evalModules {
      modules = [
        (import ./home-manager.nix { inherit self; })
        {
          options.home = {
            file = sink (linkSink {
              enable = lib.mkOption {
                type = lib.types.bool;
                default = true;
              };
            }) { };
            activation = sink (lib.types.attrsOf lib.types.raw) { };
            homeDirectory = sink lib.types.str "/home/golden";
          };
          options.assertions = sink (lib.types.listOf lib.types.raw) [ ];
          config._module.args.pkgs = hostPkgs;
        }
        module
      ];
    };

  homeFacts =
    { config, ... }:
    {
      activation = config.home.activation;
      files = config.home.file;
      baseTree = config.home.file.".local/state/config-graft/base".source.entries;
      failedAssertions = failedAssertions config;
    };

  # Plain sinks for the options both system platforms write, and platformSinks.
  sinkSystemConfig =
    hostPkgs: platformSinks: modules:
    lib.evalModules {
      modules = [
        {
          options = {
            system.activationScripts = sink (lib.types.attrsOf lib.types.raw) { };
            system.systemBuilderCommands = sink lib.types.lines "";
            assertions = sink (lib.types.listOf lib.types.raw) [ ];
            warnings = sink (lib.types.listOf lib.types.str) [ ];
            environment.etc = sink (linkSink { }) { };
          };
          config._module.args.pkgs = hostPkgs;
        }
        { options = platformSinks; }
      ]
      ++ modules;
    };

  darwinSinks.system.primaryUser = sink (lib.types.nullOr lib.types.str) null;

  nixosSinks.systemd = {
    services = sink (lib.types.attrsOf lib.types.anything) { };
    packages = sink (lib.types.listOf lib.types.package) [ ];
    package = sink lib.types.raw null;
  };

  # The reconcile script a system wrapper hands its activation, which the
  # wrapper interpolates as a store path: `lib/system.nix` called as the wrapper
  # calls it, with the script returned as is. `scriptOf` checks it is the very
  # script the wrapper's own evaluation activates.
  systemScript =
    hostPkgs: platformSinks: wrapperArguments: module:
    (sinkSystemConfig hostPkgs platformSinks [
      (
        { config, ... }:
        import ./lib/system.nix (
          {
            inherit config lib;
            pkgs = hostPkgs;
            defaultPackage = self.packages.${hostPkgs.stdenv.hostPlatform.system}.default;
            activationWiring = script: { config-graft-script = script; };
          }
          // wrapperArguments config
        )
      )
      module
    ]).config.system.activationScripts.config-graft-script;

  scriptOf =
    wrapper: activated: script:
    assert lib.assertMsg (activated == "${script}") ''
      golden.nix records a different reconcile script from the one ${wrapper}
      activates; make `systemScript`'s call match the wrapper's.
    '';
    script.text;

  darwinConfig =
    module:
    sinkSystemConfig darwinPkgs darwinSinks [
      (import ./darwin.nix { inherit self; })
      module
    ];

  darwinFacts =
    { config, ... }:
    {
      inherit (config.system) activationScripts systemBuilderCommands;
      inherit (config.environment) etc;
      inherit (config) warnings;
      failedAssertions = failedAssertions config;
    };

  moduleFile = "config-graft-module";

  nixosServices = {
    systemd.services.app = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "/bin/app";
    };
    systemd.services.worker = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig = {
        ExecStart = "/bin/worker";
        DynamicUser = true;
        StateDirectory = "worker";
      };
    };
  };

  nixosConfig =
    module:
    import "${linuxPkgs.path}/nixos/lib/eval-config.nix" {
      system = "x86_64-linux";
      modules = [
        {
          _file = moduleFile;
          imports = [ (import ./nixos.nix { inherit self; }) ];
        }
        {
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "/dev/null";
            fsType = "ext4";
          };
          system.stateVersion = "25.11";
        }
        nixosServices
        module
      ];
    };

  # Every definition the module makes of an option, which a real NixOS
  # evaluation would otherwise accept unseen beside everyone else's.
  moduleDefinitions =
    options: path:
    map (definition: definition.value) (
      builtins.filter (definition: definition.file == moduleFile)
        (lib.getAttrFromPath path options).definitionsWithLocations
    );

  nixosFacts =
    { config, options, ... }:
    {
      definitions = lib.genAttrs [
        "system.activationScripts"
        "system.systemBuilderCommands"
        "environment.etc"
        "systemd.packages"
        "systemd.services"
      ] (name: moduleDefinitions options (lib.splitString "." name));
      dropins =
        map
          (dropin: {
            inherit (dropin) name destination text;
          })
          (
            lib.concatLists (
              moduleDefinitions options [
                "systemd"
                "packages"
              ]
            )
          );
      inherit (config) warnings;
      failedAssertions = failedAssertions config;
      toplevel = config.system.build.toplevel.drvPath;
    };

  nixosBadFacts =
    { config, ... }:
    {
      inherit (config) warnings;
      failedAssertions = failedAssertions config;
    };

  escSettings = {
    NSUserKeyEquivalents."${builtins.fromJSON ''"\u001b"''}Window" = "@~n";
  };

  pluginsTree = hostPkgs: "${hostPkgs.writeTextDir "plugins/a.json" "{}"}/plugins";

  homeDarwin = {
    home.managedJson = {
      ".config/app/config.json" = {
        settings = {
          theme = "dark";
          plugins = [ { name = "a"; } ];
        };
        followSymlinks = true;
        mergeKeys = [ "plugins=name" ];
      };
      ".config/app/skip.json" = {
        settings.a = 1;
        whileRunning.skip = [ "App" ];
      };
      ".config/app/literal.json".source = ./golden-source.json;
      ".config/app/store.json".source = darwinPkgs.writeText "store.json" ''{"a": 1}'';
      ".config/app/package.json" = {
        settings.a = 1;
        package = darwinPkgs.writeShellScriptBin "config-graft" "exit 2";
      };
      ".config/app/removed.json".settings = null;
      ".config/app/inert.json".followSymlinks = true;
      "/home/golden/.config/app/absolute.json".settings.a = 1;
    };
    home.managedYaml.".config/app/config.yaml".settings.plugins = [ "git" ];
    home.managedToml.".config/app/config.toml".settings.editor.font_size = 14;
    home.managedPlist = {
      "Library/Preferences/com.example.file.plist".settings.a = 1;
      "Library/Preferences/com.example.binary.plist" = {
        settings = escSettings;
        binary = true;
      };
      "Library/Preferences/com.example.format.plist" = {
        settings.a = 1;
        format = darwinPkgs.formats.json { };
      };
      "com.example.domain" = {
        cfprefsdDomain = "com.example.domain";
        settings.a = 1;
      };
      "com.example.restart" = {
        cfprefsdDomain = "com.example.restart";
        settings.a = 1;
        whileRunning = {
          restart = [ "com.example.Restart" ];
          quitTimeout = 5;
        };
      };
      "Library/Preferences/com.example.removed.plist".settings = null;
    };
    home.managedDirectory = {
      ".config/app/plugins" = {
        source = pluginsTree darwinPkgs;
        whileRunning.restart = [ "com.example.Plugins" ];
      };
      ".config/app/root" = {
        source = pluginsTree darwinPkgs;
        manageRoot = true;
        noOwner = false;
        xattrs = "safe";
      };
      ".config/app/old-plugins" = {
        source = null;
        manageRoot = true;
      };
    };
  };

  nixosGood = {
    environment.managedJson = {
      "/etc/app/config.json" = {
        settings.theme = "dark";
        followSymlinks = true;
      };
      "/etc/app/merge.json" = {
        settings.plugins = [
          {
            name = "a";
            enabled = true;
          }
        ];
        mergeKeys = [ "plugins=name" ];
      };
      "/etc/app/unit.json" = {
        systemdService = "app";
        settings.a = 1;
      };
      "/etc/app/created.json" = {
        systemdService = "app";
        createIfMissing = true;
        settings.a = 1;
      };
      "/etc/app/unpruned.json" = {
        systemdService = "app";
        mode = "startPath";
        settings.a = 1;
        unprunedSettings.b = 2;
      };
      "/var/lib/worker/config.json" = {
        systemdService = "worker";
        mode = "startPath";
        source = "/run/secrets/worker.json";
        createIfMissing = true;
        basePath = "/var/lib/worker/base.json";
      };
      "/etc/app/removed.json".settings = null;
    };
    environment.managedYaml."/etc/app/config.yaml".settings.plugins = [ "git" ];
    environment.managedToml."/etc/app/config.toml".settings.theme = "dark";
    environment.managedPlist."/etc/app/config.plist".settings.a = 1;
    environment.managedDirectory = {
      "/etc/app/plugins".source = pluginsTree linuxPkgs;
      "/etc/app/root" = {
        source = pluginsTree linuxPkgs;
        manageRoot = true;
        noOwner = true;
      };
    };
  };

  darwinGood = {
    system.primaryUser = "golden";
    environment.managedPlist = {
      "com.example.app" = {
        cfprefsdDomain = "com.example.app";
        settings.a = 1;
        whileRunning.restart = [ "com.example.App" ];
      };
      "global" = {
        cfprefsdDomain = "NSGlobalDomain";
        settings.AppleShowAllExtensions = true;
      };
      "by-path" = {
        cfprefsdDomain = "/Library/Preferences/com.example.path";
        settings.a = 1;
        whileRunning.skip = [ "Path" ];
      };
      "/Library/Preferences/com.example.file.plist".settings.a = 1;
    };
    environment.managedJson."/etc/app/config.json".settings.a = 1;
    environment.managedDirectory."/etc/app/plugins" = {
      source = pluginsTree darwinPkgs;
      whileRunning.restart = [ "com.example.Plugins" ];
    };
  };

  homeDarwinEvaluation = homeConfig darwinPkgs homeDarwin;

  nixosGoodEvaluation = nixosConfig nixosGood;

  nixosEmptyEvaluation = nixosConfig { };

  # The NixOS reconcile script for `environment`, checked against the one
  # `evaluation` activates.
  nixosScript =
    evaluation: environment:
    scriptOf "nixos.nix"
      (builtins.head (lib.splitString " " evaluation.config.system.activationScripts.config-graft.text))
      (
        systemScript linuxPkgs nixosSinks
          (_: {
            baseInEtc = true;
            unitScoped = true;
          })
          {
            imports = [ nixosServices ];
            inherit environment;
            systemd = { inherit (evaluation.config.systemd) package; };
          }
      );

  darwinGoodEvaluation = darwinConfig darwinGood;

  facts = {
    home-manager = {
      empty = homeFacts (homeConfig darwinPkgs { });

      darwin = homeFacts homeDarwinEvaluation;

      linux = homeFacts (
        homeConfig linuxPkgs {
          home.managedJson.".config/app/config.json" = {
            settings.a = 1;
            whileRunning.skip = [ "a-very-long-process-name" ];
          };
          home.managedDirectory.".config/app/plugins".source = linuxPkgs.emptyDirectory;
        }
      );

      bad = {
        darwin = homeFacts (
          homeConfig darwinPkgs {
            home.file."overlap.json".text = "{}";
            home.managedJson = {
              "/etc/outside.json".settings.a = 1;
              "overlap.json".settings.a = 1;
              "shared.json".settings.a = 1;
              "./shared.json".settings.a = 1;
              "both.json" = {
                settings.a = 1;
                source = darwinPkgs.writeText "both.json" "{}";
              };
            };
            home.managedYaml."shared.json".settings.a = 1;
            home.managedPlist = {
              "esc.plist".settings = escSettings;
              "first" = {
                cfprefsdDomain = "com.example.shared";
                settings.a = 1;
              };
              "second" = {
                cfprefsdDomain = "com.example.shared";
                settings.b = 1;
              };
            };
          }
        );

        linux = homeFacts (
          homeConfig linuxPkgs {
            home.managedPlist."com.example.app" = {
              cfprefsdDomain = "com.example.app";
              settings.a = 1;
              whileRunning.restart = [ "com.example.App" ];
            };
            home.managedDirectory.".config/app/plugins" = {
              source = linuxPkgs.emptyDirectory;
              whileRunning.restart = [ "com.example.Plugins" ];
            };
          }
        );
      };

      options = optionDocs homeDarwinEvaluation.options.home;
    };

    nixos = {
      empty = nixosFacts nixosEmptyEvaluation // {
        activationScript = nixosScript nixosEmptyEvaluation { };
      };

      good = nixosFacts nixosGoodEvaluation // {
        activationScript = nixosScript nixosGoodEvaluation nixosGood.environment;
      };

      bad = nixosBadFacts (nixosConfig {
        environment.etc."app/etc.json".text = "{}";
        environment.managedJson = {
          "relative.json".settings.a = 1;
          "/etc/app/etc.json".settings.a = 1;
          "/etc/app/shared.json".settings.a = 1;
          "/etc/app/./shared.json".settings.a = 1;
          "/etc/app/runtime.json".source = "/run/secrets/app.json";
          "/etc/app/unpruned.json".unprunedSettings.a = 1;
          "/etc/app/mode.json" = {
            mode = "startPath";
            settings.a = 1;
          };
          "/etc/app/suffix.json" = {
            systemdService = "app.service";
            settings.a = 1;
          };
          "/etc/app/skip.json" = {
            systemdService = "app";
            whileRunning.skip = [ "app" ];
            settings.a = 1;
          };
          "/etc/app/overlap.json" = {
            systemdService = "app";
            mode = "startPath";
            settings.a = 1;
            unprunedSettings.a = 2;
          };
          "/var/lib/worker/state.json" = {
            systemdService = "worker";
            settings.a = 1;
          };
          "/etc/app/first.json" = {
            systemdService = "app";
            mode = "startPath";
            settings.a = 1;
            basePath = "/etc/app/shared-base";
          };
          "/etc/app/second.json" = {
            systemdService = "app";
            mode = "startPath";
            settings.a = 1;
            basePath = "/etc/app/shared-base";
          };
          "/etc/app/relative-base.json" = {
            systemdService = "app";
            mode = "startPath";
            settings.a = 1;
            basePath = "relative-base";
          };
          "/etc/app/base-is-target.json" = {
            systemdService = "app";
            mode = "startPath";
            settings.a = 1;
            basePath = "/etc/app/config.json";
          };
          "/etc/app/config.json".settings.a = 1;
          "/etc/confined/config.json" = {
            systemdService = "confined";
            mode = "startPath";
            settings.a = 1;
          };
          "/etc/ghost.json" = {
            systemdService = "ghost";
            mode = "startPath";
            settings.a = 1;
          };
        };
        environment.managedYaml."/etc/app/shared.json".settings.a = 1;
        environment.managedPlist = {
          "/etc/app/esc.plist".settings = escSettings;
          "/etc/app/domain.plist" = {
            cfprefsdDomain = "com.example.app";
            settings.a = 1;
            whileRunning.restart = [ "com.example.App" ];
          };
        };
        systemd.services.app = {
          reloadIfChanged = true;
          unitConfig.RefuseManualStop = true;
        };
        systemd.services.confined = {
          serviceConfig.ExecStart = "/bin/confined";
          confinement.enable = true;
        };
      });

      options = optionDocs nixosGoodEvaluation.options.environment;
    };

    nix-darwin = {
      empty = darwinFacts (darwinConfig { });

      good = darwinFacts darwinGoodEvaluation // {
        activationScript =
          scriptOf "darwin.nix"
            darwinGoodEvaluation.config.system.activationScripts.postActivation.text.content
            (
              systemScript darwinPkgs darwinSinks (config: {
                restartUser = config.system.primaryUser;
              }) darwinGood
            );
      };

      bad = darwinFacts (darwinConfig {
        environment.managedPlist = {
          "com.example.app" = {
            cfprefsdDomain = "com.example.app";
            settings.a = 1;
            whileRunning.restart = [ "com.example.App" ];
          };
          "relative-domain" = {
            cfprefsdDomain = "Library/com.example.relative";
            settings.a = 1;
          };
          "/Library/Preferences/com.example.app.plist" = {
            cfprefsdDomain = "/Library/Preferences/com.example.app";
            settings.b = 1;
          };
        };
        environment.managedJson."relative.json".settings.a = 1;
      });

      # NixOS's options minus the unit ones, so descriptions would repeat
      # NixOS's; names, types and defaults still show a wrapper's `unitScoped`.
      options = map (option: {
        inherit (option) name type;
        default = option.default or null;
      }) (optionDocs darwinGoodEvaluation.options.environment);
    };
  };

  generated = (pkgs.formats.json { }).generate "golden.json" (withoutContext facts);

  regenerate = ''cat "$(nix build --no-link --print-out-paths ".#checks.$(nix config show system).golden.json")" > modules/golden.json'';
in
pkgs.runCommand "config-graft-module-golden" { passthru.json = generated; } ''
  if ! diff -u ${./golden.json} ${generated}; then
    echo "modules/golden.json does not match what the modules generate (diff above)."
    echo "If the change is intended, regenerate it and commit the diff:"
    echo ${lib.escapeShellArg "  ${regenerate}"}
    exit 1
  fi
  touch $out
''
