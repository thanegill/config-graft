# What a fixed set of configurations makes the modules generate, diffed against
# module-snapshot.json. See "Tests and examples" in modules/CLAUDE.md for what it records and how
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
        package = throw "module-snapshot.nix uses no harness helper that reads the package";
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
  # context and its store hashes, so module-snapshot.json depends on no build and no
  # nixpkgs revision. A path is copied, as an interpolation copies it:
  # `toString` would name it inside this flake's own source, which every commit
  # moves. Multi-line text becomes a list of lines, so a change to module-snapshot.json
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

  baseReconcilerFor =
    hostPkgs:
    (import ../lib {
      inherit (hostPkgs) lib;
      pkgs = hostPkgs;
    }).reconciler.mkBaseReconciler
      { };
  inherit (baseReconcilerFor pkgs) phaseAttrsOf;

  # A reconciler's phases, each set but the base's, keyed by their hash, so the
  # phase texts shared by many reconcilers are recorded once (`reconcilerPhases`).
  phasesOf =
    drv:
    let
      base = baseReconciler drv;
    in
    lib.filterAttrs (name: value: value != (base.${name} or null)) (
      builtins.intersectAttrs (lib.genAttrs (phaseAttrsOf drv.drvAttrs) (_: null)) drv
    );

  phasesKey = phases: builtins.substring 0 12 (builtins.hashString "sha256" (builtins.toJSON phases));

  baseReconciler =
    drv: baseReconcilerFor (if drv.system == "x86_64-linux" then linuxPkgs else darwinPkgs);

  # The attributes the derivation is given that hold the build, not the entry.
  buildAttrs = [
    "buildCommand"
    "args"
    "builder"
    "stdenv"
    "system"
  ];

  # Each active entry's reconciler, by option and name, as the module builds it:
  # its attributes that differ from the base reconciler's, its callPackage inputs
  # (`tools`), by name, and the key of its phases in `reconcilerPhases`.
  reconcilersFacts = lib.mapAttrs (
    _:
    lib.mapAttrs (
      _: drv:
      let
        base = (baseReconciler drv).drvAttrs;
      in
      {
        attributes = lib.filterAttrs (
          name: value:
          !(builtins.elem name (buildAttrs ++ phaseAttrsOf drv.drvAttrs)) && (base.${name} or null) != value
        ) drv.drvAttrs;
        tools = map lib.getName drv.tools;
        phases = phasesKey (phasesOf drv);
      }
    )
  );

  # Every reconciler's phases in `reconcilerSets` (each a `managed.reconcilers`),
  # by key.
  reconcilerPhases =
    reconcilerSets:
    builtins.listToAttrs (
      map (drv: lib.nameValuePair (phasesKey (phasesOf drv)) (phasesOf drv)) (
        lib.concatMap (set: lib.concatMap builtins.attrValues (builtins.attrValues set)) reconcilerSets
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
      reconcilers = reconcilersFacts config.home.managed.reconcilers;
      inherit (config) warnings;
      failedAssertions = failedAssertions config;
    };

  # The reconcile script a system wrapper's `evaluation` records, checked to be
  # the very script the wrapper activates (`activated`, a store path).
  scriptOf =
    wrapper: activated: evaluation:
    let
      script = evaluation.config.environment.managed.activationScript;
    in
    assert lib.assertMsg (activated == "${script}") ''
      ${wrapper} activates a different script from its `environment.managed.activationScript`.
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
      inherit (config.system) activationScripts;
      inherit (config.environment) etc;
      inherit (config) warnings;
      reconcilers = reconcilersFacts config.environment.managed.reconcilers;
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

  nixosConfig =
    module:
    nixosEval {
      pkgs = linuxPkgs;
      inherit self;
      modules = [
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
        "environment.etc"
        "systemd.packages"
        "systemd.services"
      ] (name: moduleDefinitions options (lib.splitString "." name));
      systemdUnitDropIns = map (reconciler: reconciler.systemdUnitDropIn) (
        lib.concatLists (
          moduleDefinitions options [
            "systemd"
            "packages"
          ]
        )
      );
      inherit (config) warnings;
      reconcilers = reconcilersFacts config.environment.managed.reconcilers;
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
      ".config/app/literal.json".source = ./module-snapshot-source.json;
      ".config/app/package.json" = {
        settings.a = 1;
        package = darwinPkgs.writeShellScriptBin "config-graft-entry" "exit 2";
      };
      ".config/app/removed.json".settings = null;
      ".config/app/override.json" = {
        settings.a = 1;
        reconciler = old: {
          configGraftArgs = old.configGraftArgs ++ [
            "--indent"
            "2"
          ];
          preCheckTarget = ''
            info "Checking $target"
          '';
        };
      };
      ".mozilla/firefox/default/search.json.mozlz4" = {
        settings.engines = [ { id = "bing"; } ];
        mergeKeys = [ "engines=id" ];
        reconciler = old: {
          runtimeInputs = old.runtimeInputs ++ [ darwinPkgs.mozlz4a ];
          decodePhase = ''
            mozlz4a -d "$in" "$out"
          '';
          encodePhase = ''
            mozlz4a "$in" "$out"
          '';
        };
      };
      # Replaces every phase that carries a safety rule on a Darwin file entry,
      # which warns for each.
      ".config/app/unsafe.json" = {
        settings.a = 1;
        whileRunning.restart = [ "com.example.Unsafe" ];
        reconciler = _: {
          guardPhase = "";
          graftPhase = ''
            config-graft "$format" "$target" "$desired" || true
          '';
          releasePhase = "";
        };
      };
      ".config/app/inert.json".followSymlinks = true;
      "/home/golden/.config/app/absolute.json".settings.a = 1;
      ".config/app/indent.json" = {
        settings.a = 1;
        mergeKeys = [ "plugins=name" ];
        args = [
          "--indent"
          "4"
        ];
      };
      ".config/app/forced.json" = {
        settings.a = 1;
        followSymlinks = true;
        args = lib.mkForce [
          "--indent"
          "tab"
        ];
      };
    };
    home.managedYaml.".config/app/config.yaml".settings.plugins = [ "git" ];
    home.managedXml.".config/app/config.xml" = {
      settings.configuration = {
        gui."@enabled" = true;
        folder = [ { "@id" = "music"; } ];
      };
      mergeKeys = [ "configuration/folder=@id" ];
      lists = [ "configuration/device" ];
    };
    home.managedPlist = {
      "Library/Preferences/com.example.binary.plist" = {
        settings = escSettings;
        binary = true;
      };
      "Library/Preferences/com.example.format.plist" = {
        settings.a = 1;
        format = darwinPkgs.formats.json { };
      };
      "com.example.unsafe" = {
        cfprefsdDomain = "com.example.unsafe";
        settings.a = 1;
        reconciler = _: {
          checkTargetPhase = ''
            scratch=$(mktemp)
            defaults export "$target" "$scratch" || true
          '';
        };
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
        settings = {
          a = 1;
          b = {
            _keep = true;
            value = 2;
          };
          c.d._keep = true;
        };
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
      "/etc/app/start-keep.json" = {
        systemdService = "app";
        mode = "startPath";
        settings.b._keep = true;
      };
      "/etc/app/unsafe-unit.json" = {
        systemdService = "app";
        settings.a = 1;
        reconciler = _: { cleanupPhase = ""; };
      };
      "/etc/app/unsafe-start.json" = {
        systemdService = "app";
        mode = "startPath";
        settings.a = 1;
        reconciler = _: { cleanupPhase = ""; };
      };
      "/etc/app/packed.json.gz" = {
        systemdService = "app";
        mode = "startPath";
        settings.a = 1;
        reconciler = old: {
          runtimeInputs = old.runtimeInputs ++ [ linuxPkgs.gzip ];
          decodePhase = ''
            gzip -dc "$in" >"$out"
          '';
          encodePhase = ''
            gzip -cn "$in" >"$out"
          '';
        };
      };
    };
    environment.managedPlist."/etc/app/start.plist" = {
      systemdService = "app";
      mode = "startPath";
      binary = true;
      settings.a = 1;
    };
    environment.managedXml."/etc/app/start.xml" = {
      systemdService = "app";
      mode = "startPath";
      settings.r.a = [ 1 ];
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
  # the snapshot records only four, so a write the wrapper adds elsewhere fails here.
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

  # The NixOS reconcile script `evaluation` activates.
  nixosScript =
    evaluation:
    scriptOf "nixos.nix"
      (lib.removeSuffix "\n" evaluation.config.system.activationScripts.config-graft.text)
      evaluation;

  darwinGoodEvaluation = darwinConfig darwinGood;

  homeLinuxEvaluation = homeConfig linuxPkgs {
    home.managedJson.".config/app/config.json" = {
      settings.a = 1;
      whileRunning.skip = [ "a-very-long-process-name" ];
    };
  };

  nixosGoodScript = nixosScript nixosGoodEvaluation;

  darwinGoodScript =
    scriptOf "darwin.nix"
      darwinGoodEvaluation.config.system.activationScripts.postActivation.text.content
      darwinGoodEvaluation;

  facts = {
    reconcilerPhases = reconcilerPhases [
      homeDarwinEvaluation.config.home.managed.reconcilers
      homeLinuxEvaluation.config.home.managed.reconcilers
      nixosGoodEvaluation.config.environment.managed.reconcilers
      darwinGoodEvaluation.config.environment.managed.reconcilers
    ];

    home-manager = {
      empty = homeFacts (homeConfig darwinPkgs { });

      darwin = homeFacts homeDarwinEvaluation;

      linux = homeFacts homeLinuxEvaluation;

      # Its `source` takes a path literal or a store path, not NixOS's any
      # absolute path. An XML entry's options are a JSON entry's plus the XML-only
      # ones.
      entryOptions = entryOptionLines homeDarwinEvaluation.options.home [
        "managedJson"
        "managedXml"
      ];

      bad = {
        darwin = homeBadFacts (
          homeConfig darwinPkgs {
            home.file."overlap.json".text = "{}";
            home.managedJson = {
              "/etc/outside.json".settings.a = 1;
              "overlap.json".settings.a = 1;
              "shared.json".settings.a = 1;
              "./shared.json".settings.a = 1;
              "module-flags.json" = {
                settings.a = 1;
                args = [
                  "--check"
                  "--base=old.json"
                ];
              };
              "both.json" = {
                settings.a = 1;
                source = darwinPkgs.writeText "both.json" "{}";
              };
            };
            home.managedYaml."shared.json".settings.a = 1;
            home.managedXml."shape.xml" = {
              settings."!DOCTYPE" = "r [ ]";
              settings.r = {
                a = [ [ 1 ] ];
                "@b".c = 1;
                "" = [ 2 ];
                d = {
                  "#text" = "t";
                  e = 1;
                };
              };
              lists = [
                "r"
                "r//a"
              ];
            };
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
              "file-flags" = {
                cfprefsdDomain = "com.example.file-flags";
                settings.a = 1;
                args = [
                  "--plist-format"
                  "xml"
                  "--follow-symlinks"
                ];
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
        activationScript = nixosScript nixosEmptyEvaluation;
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
          "/etc/app/keep.json".settings = {
            a = [ { _keep = true; } ];
            "b.c"._keep = true;
          };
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
          "/etc/hidden/config.json" = {
            systemdService = "hidden";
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
        systemd.services.hidden.serviceConfig = {
          ExecStart = "/bin/hidden";
          TemporaryFileSystem = "/nix/var";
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

  generated = (pkgs.formats.json { }).generate "module-snapshot.json" (withoutContext facts);

  # `checks.<system>.inline-shell`: shellcheck over every piece of shell the good
  # configurations generate, as they generate it: each home-manager snippet, the
  # system reconcile scripts and NixOS's `config-graft` snippet. A reconciler's
  # scripts are shellchecked by its own build, and a drop-in holds no shell: each
  # `ExecStartPre=` runs a program. Nothing is built: the text loses its string
  # context first. A home-manager snippet runs inside its activation, so its file
  # opens with what that declares.
  shellFile =
    name: preamble: text:
    pkgs.writeText name (preamble + builtins.unsafeDiscardStringContext text);

  # What home-manager's activation gives the snippets: `run`, and the `DRY_RUN`
  # it honours.
  homeContext = ''
    #!/usr/bin/env bash
    declare -x DRY_RUN
    run() { "$@"; }
  '';

  # One file per snippet, as each is its own activation step.
  homeSnippets =
    platform: evaluation:
    lib.mapAttrsToList (
      name: entry: shellFile "home-${platform}-${name}.sh" homeContext entry.data
    ) evaluation.config.home.activation;

  inlineShell =
    pkgs.runCommand "config-graft-inline-shell"
      {
        nativeBuildInputs = [ pkgs.shellcheck ];
        scripts = [
          (shellFile "nixos-reconcile.sh" "" nixosGoodScript)
          (shellFile "nixos-reconcile-empty.sh" "" (nixosScript nixosEmptyEvaluation))
          (shellFile "nixos-snippet.sh" "#!/usr/bin/env bash\n"
            nixosGoodEvaluation.config.system.activationScripts.config-graft.text
          )
          (shellFile "darwin-reconcile.sh" "" darwinGoodScript)
        ]
        ++ homeSnippets "darwin" homeDarwinEvaluation
        ++ homeSnippets "linux" homeLinuxEvaluation;
      }
      ''
        shellcheck --shell=bash $scripts
        touch $out
      '';

  regenerate = ''cat "$(nix build --no-link --print-out-paths ".#checks.$(nix config show system).module-snapshot.json")" > modules/tests/module-snapshot.json'';
in
pkgs.runCommand "config-graft-module-snapshot"
  {
    passthru = {
      json = generated;
      inherit inlineShell;
    };
  }
  ''
    if ! diff -u ${./module-snapshot.json} ${generated}; then
      echo "modules/tests/module-snapshot.json does not match what the modules generate (diff above)."
      echo "If the change is intended, regenerate it and commit the diff:"
      echo ${lib.escapeShellArg "  ${regenerate}"}
      exit 1
    fi
    touch $out
  ''
