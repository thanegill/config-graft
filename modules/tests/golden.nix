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
  inherit
    (import ./harness.nix {
      t = {
        inherit lib pkgs;
        package = throw "golden.nix uses no harness helper that reads the package";
      };
    })
    failedAssertions
    homeModuleEval
    systemSinkEval
    nixosSinks
    darwinSinks
    moduleFile
    nixosEval
    ;

  standIn = hostPkgs: hostPkgs.writeShellScriptBin "config-graft" "exit 1";

  self.packages = {
    x86_64-linux.default = standIn linuxPkgs;
    aarch64-darwin.default = standIn darwinPkgs;
  };

  # Every store path's hash, which a `flake.lock` bump changes everywhere at
  # once, as a placeholder; the name after it stays.
  withoutStoreHashes =
    text:
    lib.concatMapStrings (piece: if builtins.isList piece then "/nix/store/<hash>-" else piece) (
      builtins.split "/nix/store/[0-9a-z]{32}-" text
    );

  # Derivations and paths become their store paths, and every string loses its
  # context and its store hashes, so golden.json depends on no build and no
  # nixpkgs revision. A path is copied, as an interpolation copies it:
  # `toString` would name it inside this flake's own source, which every commit
  # moves. Multi-line text becomes a list of lines, so a change to golden.json
  # diffs line by line.
  withoutContext =
    value:
    if lib.isDerivation value || builtins.isPath value then
      withoutStoreHashes (builtins.unsafeDiscardStringContext "${value}")
    else if builtins.isString value then
      let
        text = withoutStoreHashes (builtins.unsafeDiscardStringContext value);
      in
      if lib.hasInfix "\n" text then lib.splitString "\n" text else text
    else if builtins.isList value then
      map withoutContext value
    else if builtins.isAttrs value then
      builtins.mapAttrs (_: withoutContext) value
    else
      value;

  # The entry options of `names` (under `options`), each as its name, type and
  # default: what a refactor of the option types could change unseen.
  # Descriptions are left to review.
  entryOptionLines =
    options: names:
    map
      (
        option:
        let
          default = lib.optionalString (option ? default) " = ${option.default.text}";
        in
        "${option.name}: ${option.type}${default}"
      )
      (
        builtins.filter (option: option.visible != false && !option.internal) (
          lib.optionAttrSetToDocList (lib.getAttrs names options)
        )
      );

  homeConfig =
    hostPkgs: module:
    homeModuleEval {
      pkgs = hostPkgs;
      inherit self;
      modules = [
        { home.homeDirectory = lib.mkDefault "/home/golden"; }
        module
      ];
    };

  homeBadFacts =
    { config, ... }:
    {
      failedAssertions = failedAssertions config;
    };

  homeFacts =
    { config, ... }:
    {
      activation = config.home.activation;
      files = config.home.file;
      baseTree = config.home.file.".local/state/config-graft/base".source.entries;
      failedAssertions = failedAssertions config;
    };

  # The reconcile script a system wrapper hands its activation, which the
  # wrapper interpolates as a store path: `lib/system.nix` called as the wrapper
  # calls it, with the script returned as is. `scriptOf` checks it is the very
  # script the wrapper's own evaluation activates.
  systemScript =
    hostPkgs: platformSinks: wrapperArguments: module:
    (systemSinkEval {
      pkgs = hostPkgs;
      inherit platformSinks;
      modules = [
        (
          { config, ... }:
          import ../lib/system.nix (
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
      ];
    }).config.system.activationScripts.config-graft-script;

  scriptOf =
    wrapper: activated: script:
    assert lib.assertMsg (activated == "${script}") ''
      golden.nix records a different reconcile script from the one ${wrapper}
      activates; make `systemScript`'s call match the wrapper's.
    '';
    script.text;

  darwinConfig =
    module:
    systemSinkEval {
      pkgs = darwinPkgs;
      platformSinks = darwinSinks;
      modules = [
        (import ../darwin.nix { inherit self; })
        module
      ];
    };

  darwinFacts =
    { config, ... }:
    {
      inherit (config.system) activationScripts systemBuilderCommands;
      inherit (config.environment) etc;
      inherit (config) warnings;
      failedAssertions = failedAssertions config;
    };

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

  # A start-path `ExecStartPre` script reaches its drop-in only as a store path,
  # whose hash golden.json no longer keeps, so each of the module's scripts but
  # the activation one (which `scriptOf` matches by its real path) interpolates
  # as its text instead, marked where it starts and ends.
  inlineScripts = _: prev: {
    writeShellScript =
      name: text:
      let
        script = prev.writeShellScript name text;
      in
      if lib.hasPrefix "config-graft-" name && name != "config-graft-activation" then
        script // { outPath = "<script ${name}>\n${text}<end ${name}>"; }
      else
        script;
  };

  nixosConfig =
    module:
    nixosEval {
      pkgs = linuxPkgs;
      inherit self;
      modules = [
        { nixpkgs.overlays = [ inlineScripts ]; }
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
    };

  systemBadFacts =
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
      ".config/app/literal.json".source = ./golden-source.json;
      ".config/app/package.json" = {
        settings.a = 1;
        package = darwinPkgs.writeShellScriptBin "config-graft-entry" "exit 2";
      };
      ".config/app/removed.json".settings = null;
      ".config/app/inert.json".followSymlinks = true;
      "/home/golden/.config/app/absolute.json".settings.a = 1;
    };
    home.managedYaml.".config/app/config.yaml".settings.plugins = [ "git" ];
    home.managedPlist = {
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
        settings.items = [ { name = "a"; } ];
        mergeKeys = [ "items=name" ];
        whileRunning = {
          restart = [ "com.example.Restart" ];
          quitTimeout = 5;
        };
      };
    };
    home.managedDirectory = {
      ".config/app/root" = {
        source = pluginsTree darwinPkgs;
        manageRoot = true;
        noOwner = false;
        xattrs = "safe";
        whileRunning.restart = [ "com.example.Plugins" ];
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
      "/etc/app/unit.json" = {
        systemdService = "app";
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
      "/etc/app/start.json" = {
        systemdService = "app";
        mode = "startPath";
        followSymlinks = true;
        settings.plugins = [ { name = "a"; } ];
        mergeKeys = [ "plugins=name" ];
      };
      "/etc/app/start-removed.json" = {
        systemdService = "app";
        mode = "startPath";
        settings = null;
      };
      "/etc/app/start-unpruned.json" = {
        systemdService = "app";
        mode = "startPath";
        unprunedSettings.b = 2;
      };
    };
    environment.managedPlist."/etc/app/start.plist" = {
      systemdService = "app";
      mode = "startPath";
      binary = true;
      settings.a = 1;
    };
    environment.managedDirectory."/etc/app/plugins" = {
      source = pluginsTree linuxPkgs;
      manageRoot = true;
      noOwner = true;
      whileRunning.skip = [ "app" ];
    };
  };

  darwinGood = {
    system.primaryUser = "golden";
    environment.managedPlist = {
      "com.example.app" = {
        cfprefsdDomain = "com.example.app";
        settings.items = [ { name = "a"; } ];
        mergeKeys = [ "items=name" ];
        whileRunning.restart = [ "com.example.App" ];
      };
      "by-path" = {
        cfprefsdDomain = "/Library/Preferences/com.example.path";
        settings.a = 1;
      };
      "removed" = {
        cfprefsdDomain = "com.example.removed";
        settings = null;
      };
      "/Library/Preferences/com.example.file.plist".settings.a = 1;
    };
  };

  homeDarwinEvaluation = homeConfig darwinPkgs homeDarwin;

  nixosGoodEvaluation = nixosConfig nixosGood;

  nixosEmptyEvaluation = nixosConfig { };

  # nixos.nix itself over the NixOS sinks, as `darwinConfig` evaluates
  # darwin.nix: the real evaluation accepts a definition of any option, and
  # golden records only five, so a write the wrapper adds elsewhere fails here.
  nixosWrapperWrites = systemSinkEval {
    pkgs = linuxPkgs;
    platformSinks = nixosSinks;
    modules = [
      (import ../nixos.nix { inherit self; })
      {
        imports = [ nixosServices ];
        inherit (nixosGood) environment;
      }
    ];
  };

  # The NixOS reconcile script for `environment`, checked against the one
  # `evaluation` activates.
  nixosScript =
    evaluation: environment:
    scriptOf "nixos.nix"
      (builtins.head (lib.splitString " " evaluation.config.system.activationScripts.config-graft.text))
      (
        systemScript (linuxPkgs.extend inlineScripts) nixosSinks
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

  homeLinuxEvaluation = homeConfig linuxPkgs {
    home.managedJson.".config/app/config.json" = {
      settings.a = 1;
      whileRunning.skip = [ "a-very-long-process-name" ];
    };
  };

  nixosGoodScript = nixosScript nixosGoodEvaluation nixosGood.environment;

  darwinGoodScript =
    scriptOf "darwin.nix"
      darwinGoodEvaluation.config.system.activationScripts.postActivation.text.content
      (
        systemScript darwinPkgs darwinSinks (config: {
          restartUser = config.system.primaryUser;
        }) darwinGood
      );

  facts = {
    home-manager = {
      empty = homeFacts (homeConfig darwinPkgs { });

      darwin = homeFacts homeDarwinEvaluation;

      linux = homeFacts homeLinuxEvaluation;

      # Its `source` takes a path literal or a store path, not NixOS's any
      # absolute path.
      entryOptions = entryOptionLines homeDarwinEvaluation.options.home [ "managedJson" ];

      bad = {
        darwin = homeBadFacts (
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

        linux = homeBadFacts (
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
    };

    nixos = {
      empty = nixosFacts nixosEmptyEvaluation // {
        activationScript = nixosScript nixosEmptyEvaluation { };
      };

      good =
        assert builtins.seq nixosWrapperWrites.config.system.activationScripts true;
        nixosFacts nixosGoodEvaluation
        // {
          activationScript = nixosGoodScript;
        };

      bad = systemBadFacts (nixosConfig {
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

      # A plist entry's options are a JSON entry's plus the plist-only ones;
      # NixOS adds the unit ones.
      entryOptions = entryOptionLines nixosGoodEvaluation.options.environment [
        "managedPlist"
        "managedDirectory"
      ];
    };

    nix-darwin = {
      empty = darwinFacts (darwinConfig { });

      good = darwinFacts darwinGoodEvaluation // {
        activationScript = darwinGoodScript;
      };

      bad = systemBadFacts (darwinConfig {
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
    };
  };

  generated = (pkgs.formats.json { }).generate "golden.json" (withoutContext facts);

  # `checks.<system>.inline-shell`: shellcheck over every piece of shell the good
  # configurations generate, as they generate it: each home-manager snippet, the
  # system reconcile scripts (inline directory entries and BASE root chain
  # included), NixOS's wiring snippets, the system builder's commands and each
  # drop-in's `ExecStartPre` script, taken from where `inlineScripts` inlined it.
  # Nothing is built: the text loses its string context first. A snippet runs
  # inside its platform's activation (or the toplevel's builder), so each file
  # opens with what that context declares.
  shellFile =
    name: preamble: text:
    pkgs.writeText name (preamble + builtins.unsafeDiscardStringContext text);

  # What home-manager's activation gives the snippets: `run` (which honours
  # `DRY_RUN`), `verboseEcho`, and `oldGenPath` once a previous generation exists.
  homeContext = ''
    #!/usr/bin/env bash
    declare DRY_RUN oldGenPath
    run() { "$@"; }
    verboseEcho() { :; }
  '';

  # One file per snippet, as each is its own activation step.
  homeSnippets =
    platform: evaluation:
    lib.mapAttrsToList (
      name: entry: shellFile "home-${platform}-${name}.sh" homeContext entry.data
    ) evaluation.config.home.activation;

  # NixOS's activation defines `systemConfig` for every snippet.
  nixosContext = ''
    #!/usr/bin/env bash
    declare systemConfig
  '';

  nixosWiring =
    lib.concatMapStrings (name: nixosGoodEvaluation.config.system.activationScripts.${name}.text + "\n")
      [
        "config-graft-etc-static"
        "config-graft"
      ];

  inlineShell =
    pkgs.runCommand "config-graft-inline-shell"
      {
        nativeBuildInputs = [ pkgs.shellcheck ];
        scripts = [
          (shellFile "nixos-reconcile.sh" "" nixosGoodScript)
          (shellFile "nixos-reconcile-empty.sh" "" (nixosScript nixosEmptyEvaluation { }))
          (shellFile "nixos-wiring.sh" nixosContext nixosWiring)
          (shellFile "darwin-reconcile.sh" "" darwinGoodScript)
          # The toplevel's builder runs these, where stdenv declares `out`.
          (shellFile "system-builder.sh" "#!/usr/bin/env bash\ndeclare out\n" (
            lib.concatStrings (
              moduleDefinitions nixosGoodEvaluation.options [
                "system"
                "systemBuilderCommands"
              ]
            )
            + darwinGoodEvaluation.config.system.systemBuilderCommands
          ))
        ]
        ++ homeSnippets "darwin" homeDarwinEvaluation
        ++ homeSnippets "linux" homeLinuxEvaluation;
        dropins = map (dropin: shellFile "${dropin.name}.conf" "" dropin.text) (
          lib.concatLists (
            moduleDefinitions nixosGoodEvaluation.options [
              "systemd"
              "packages"
            ]
          )
        );
      }
      ''
        # Each drop-in's ExecStartPre script, inlined between `<script NAME>` and
        # `<end NAME>` markers, becomes a file of its own; a script inlined inside
        # another stands there as the store path it is run by, after whatever
        # preceded it on its line. Unbalanced markers fail the check.
        mkdir dropins
        for dropin in $dropins; do
          awk -v dir=dropins '
            match($0, /<script [^>]*>$/) {
              name = substr($0, RSTART + 8, RLENGTH - 9)
              if (depth) {
                print substr($0, 1, RSTART - 1) "/nix/store/00000000000000000000000000000000-" name > file[depth]
              }
              file[++depth] = dir "/" name ".sh"
              print "#!/usr/bin/env bash" > file[depth]
              next
            }
            /^<end [^>]*>$/ { close(file[depth--]); next }
            depth { print > file[depth] }
            END {
              if (depth) {
                print "unbalanced <script>/<end> markers in " FILENAME > "/dev/stderr"
                exit 1
              }
            }
          ' "$dropin"
        done
        ls dropins/*.sh > /dev/null
        shellcheck --shell=bash $scripts dropins/*.sh
        touch $out
      '';

  regenerate = ''cat "$(nix build --no-link --print-out-paths ".#checks.$(nix config show system).golden.json")" > modules/tests/golden.json'';
in
pkgs.runCommand "config-graft-module-golden"
  {
    passthru = {
      json = generated;
      inherit inlineShell;
    };
  }
  ''
    if ! diff -u ${./golden.json} ${generated}; then
      echo "modules/tests/golden.json does not match what the modules generate (diff above)."
      echo "If the change is intended, regenerate it and commit the diff:"
      echo ${lib.escapeShellArg "  ${regenerate}"}
      exit 1
    fi
    touch $out
  ''
