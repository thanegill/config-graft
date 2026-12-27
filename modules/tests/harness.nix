# The module tests' shared helpers: the entry stub, the stub `defaults` and
# `pgrep` (never the real ones), and the home-manager, system and NixOS
# evaluators, which module-snapshot.nix shares.
{ t }:
let
  inherit (t)
    lib
    package
    pkgs
    ;
  inherit (import ../lib/xml.nix) xmlListPaths;

  # The lib as a module with `pkgs` imports it; `libOf` for a test's own `pkgs`.
  libOf = pkgs: import ../lib { inherit lib pkgs; };
  configGraftLib = libOf pkgs;

  # An entry as the submodule would produce it, so `entryReconciler` and
  # `mkDesired` see the same shape they see in a real module.
  entry =
    overrides:
    {
      package = pkgs.hello;
      source = null;
      settings = { };
      format = pkgs.formats.plist { };
      cfprefsdDomain = null;
      binary = false;
      followSymlinks = false;
      mergeKeys = [ ];
      lists = [ ];
      decode = null;
      encode = null;
      skipIfRunning = [ ];
      restartIfChanged = [ ];
      quitTimeout = 10;
      reconciler = null;
    }
    // overrides;

  # `pkgs` as a Darwin or a Linux host sees it, for the decisions keyed on the
  # platform: `mkEntryAssertions`' cfprefsd guard and which `pgrep` the script runs.
  hostPkgs =
    darwin:
    pkgs
    // {
      stdenv = pkgs.stdenv // {
        hostPlatform = pkgs.stdenv.hostPlatform // {
          isDarwin = darwin;
          system = if darwin then "aarch64-darwin" else "x86_64-linux";
        };
      };
    };

  # The `args` a hand-built entry's other options define, as its submodule
  # defines them (`options.nix`, and its record in `formats/`, which gives a
  # `cfprefsdDomain` entry no `binary` or `followSymlinks` flag).
  entryArgs =
    { format, entry, ... }:
    lib.optionals (format.name != "plist" || (entry.cfprefsdDomain or null) == null) (
      lib.optionals (format.name == "plist" && entry.binary or false) [
        "--plist-format"
        "binary"
      ]
      ++ lib.optional (entry.followSymlinks or false) "--follow-symlinks"
    )
    ++ lib.optionals (format.name == "xml") (
      map (path: "--list=${path}") (lib.unique (xmlListPaths lib entry.settings ++ entry.lists))
    )
    ++ map (spec: "--merge-key=${spec}") (entry.mergeKeys or [ ]);

  # A hand-built entry as its submodule would leave it: its `args`, unless it
  # sets them, what the submodule defines from its other options, and a `source`
  # of `desired` when a test gives one.
  filledEntry =
    args:
    {
      args = entryArgs args;
    }
    // args.entry
    // lib.optionalAttrs (args ? desired) { source = args.desired; };

  # The test platform's builder over a format's: home-manager's, as
  # home-manager.nix builds it (Darwin's with `restartIfChanged` as
  # `restartUser`, as darwin.nix's, or Linux's; then home-manager's), then the
  # stub `defaults` (never the real one) and `commands.pgrep` ahead of the tools
  # on PATH, put there by an `overrideAttrs` on each result, since a builder
  # over another adds its tools after the one below's. It records no BASE, which
  # home-manager's would do through the real `nix-store`; the runs of the
  # modules' own activation check that.
  testPlatform =
    args: format:
    let
      inherit ((libOf args.pkgs).reconciler) withHomeManager withDarwin withLinux;
      darwin = args.pkgs.stdenv.hostPlatform.isDarwin;
      stubbed =
        builder:
        builder
        // {
          __functor =
            _: builderArgs:
            (builder builderArgs).overrideAttrs (
              _finalAttrs: previousAttrs: {
                runtimeInputs = [
                  stubDefaults
                ]
                ++ lib.optional (args ? commands.pgrep) args.commands.pgrep
                ++ previousAttrs.runtimeInputs;
                recordPhase = "";
              }
            );
          override = newInputs: stubbed (builder.override newInputs);
        };
    in
    {
      builder = stubbed (
        withHomeManager (if darwin then withDarwin format.builder else withLinux format.builder)
      );
      args = lib.optionalAttrs (darwin && args ? restartUser && args.restartUser != null) {
        asUser = args.restartUser;
      };
    };

  # The reconciler of a hand-built entry (`entry`) in `format` at `target` (the
  # entry's own by default; a domain's is its `cfprefsdDomain`, by path when
  # `domainByPath`, as the system modules address it), at `testPlatform`. An
  # argument the helpers don't know is refused.
  fileReconciler =
    args:
    let
      unknown = lib.subtractLists [
        "lib"
        "pkgs"
        "format"
        "entry"
        "name"
        "option"
        "target"
        "desired"
        "domainByPath"
        "commands"
        "restartUser"
        "honourDryRun"
      ] (builtins.attrNames args);
      entry = filledEntry args;
      testLib = libOf args.pkgs;
      # The format record, with whatever the test gives on top.
      format = testLib.formats.${args.format.name} // args.format;
      domain = format.name == "plist" && entry.cfprefsdDomain != null;
    in
    assert lib.assertMsg (unknown == [ ]) "unknown test arguments: ${toString unknown}";
    testLib.entryReconciler {
      inherit entry;
      option = args.option or "test";
      name = args.name or "test";
      format = if domain then format.domain else format;
      target =
        if !domain then
          args.target or entry.target
        else if args.domainByPath or false then
          testLib.systemDomain entry.cfprefsdDomain
        else
          entry.cfprefsdDomain;
      platform = testPlatform args (if domain then format.domain else format);
    };

  # A hand-built entry's activation snippet, which takes BASE from `$_base`, a
  # BASE link, when a test sets it (`setBase`).
  fileReconcile =
    args:
    configGraftLib.activationLine {
      reconciler = fileReconciler (removeAttrs args [ "honourDryRun" ]);
      baseLink = testBaseLink;
      honourDryRun = args.honourDryRun or false;
    };

  testBaseLink = ''"''${_base-}"'';

  # Shell that defines `set_base FILE TARGET`, which points `$_base` at a link as a
  # run that applied FILE to TARGET leaves it.
  setBase = ''
    set_base() {
      mkdir -p applied
      ln -sfn "$(realpath "$1")" applied/base
      printf '%s\n' "$2" > applied/target
      ln -sfn applied base
      _base=base
    }
  '';

  # The reconciler of a hand-built directory entry at `target`, at `testPlatform`.
  directoryReconciler =
    args:
    (libOf args.pkgs).entryReconciler {
      inherit (args) target;
      option = "test";
      name = "test";
      format = (libOf args.pkgs).directoryFormat;
      entry =
        let
          given = args.entry;
        in
        {
          skipIfRunning = [ ];
          restartIfChanged = [ ];
          quitTimeout = 10;
          reconciler = null;
          # As the directory format record's options define it (`formats/`).
          args =
            lib.optional ((given.manageRoot or false) && given.source != null) "--manage-root"
            ++ lib.optional (given.noOwner or false) "--no-owner"
            ++ lib.optionals ((given.xattrs or "all") != "all") [
              "--xattrs"
              given.xattrs
            ];
        }
        // given;
      platform = testPlatform args (libOf args.pkgs).directoryFormat;
    };

  directoryReconcile =
    args:
    configGraftLib.activationLine {
      reconciler = directoryReconciler args;
      baseLink = testBaseLink;
      honourDryRun = args.honourDryRun or false;
    };

  # The reconciler of a plist entry with `overrides`, on a Darwin or Linux host.
  reconcilerOn =
    darwin: overrides:
    fileReconciler {
      inherit lib;
      pkgs = hostPkgs darwin;
      format = {
        name = "plist";
      };
      entry = entry ({ target = "/target.plist"; } // overrides);
    };

  reconcilerOf = reconcilerOn true;

  # An entry's option defaults, `binary`'s computed from `cfprefsdDomain` among
  # them, observed through the evaluated option modules rather than the plain
  # attrset above.
  resolvedEntry = resolvedEntryOf "plist";

  resolvedEntryOf =
    formatName: parent: overrides:
    let
      format = configGraftLib.formats.${formatName};
    in
    (lib.evalModules {
      modules = [
        { _module.args.pkgs = pkgs; }
        {
          options.${parent}.${format.optionName} = lib.mkOption {
            type = lib.types.attrsOf (lib.types.submodule { });
            default = { };
          };
        }
        (configGraftLib.entryOptions {
          inherit parent format;
          defaultPackage = pkgs.hello;
          targetOption = lib.mkOption { type = lib.types.str; };
        })
        (format.optionsModule {
          inherit parent;
          cfprefsdDescription = "test";
        })
        { ${parent}.${format.optionName}.probe = overrides; }
      ];
    }).config.${parent}.${format.optionName}.probe;

  # A failing export still leaves a well-formed empty plist behind, so the exit
  # status is the only thing that can tell it from a missing domain.
  stubDefaults = pkgs.writeShellScriptBin "defaults" ''
    echo "$*" >> "$STUB_LOG"
    case "$1:$STUB_EXPORT" in
      export:fail)
        cp "$STUB_DIR/empty.plist" "$3"
        echo "stub: export failed" >&2
        exit 1
        ;;
      export:existing) cp "$STUB_DIR/existing.plist" "$3" ;;
      export:corrupt) echo "not a plist" > "$3" ;;
      export:importfails) cp "$STUB_DIR/existing.plist" "$3" ;;
      import:importfails)
        echo "stub: import failed" >&2
        exit 1
        ;;
      import:*) cp "$3" "$STUB_DIR/imported.plist" ;;
    esac
  '';

  # A generated reconcile script as an activation runs it: with the helpers
  # home-manager provides, under `set -euo pipefail` when `STRICT=1` (home-manager)
  # and without errexit otherwise (the system script), and followed by a marker
  # that only prints if nothing aborted the run.
  scenario =
    name: reconcile:
    pkgs.writeShellScript name ''
      if [[ $STRICT == 1 ]]; then set -euo pipefail; fi
      run() { "$@"; }
      ${reconcile}
      echo "reached the next entry"
    '';

  sink =
    type: default:
    lib.mkOption {
      inherit type default;
    };

  # `home.file` or `environment.etc`: links by name, each with a `target` of the
  # type the platform gives it.
  linkSink =
    targetType: extraOptions:
    lib.types.attrsOf (
      lib.types.submodule (
        { name, ... }:
        {
          freeformType = lib.types.attrsOf lib.types.raw;
          options = {
            target = lib.mkOption {
              type = targetType;
              default = name;
            };
          }
          // extraOptions;
        }
      )
    );

  # The home-manager module evaluated without a home-manager input:
  # `lib.hm.dag.entryAfter` and the few options the module writes are stubbed,
  # which is enough to read each activation entry's ordering. module-snapshot.nix uses it
  # too, with its own `pkgs` and stand-in package.
  homeModuleEval =
    {
      pkgs,
      self,
      modules,
    }:
    (lib.extend (
      _: _: {
        hm.dag.entryAfter = after: data: { inherit after data; };
      }
    )).evalModules
      {
        modules = [
          (import ../home-manager.nix { inherit self; })
          {
            options.home = {
              file = sink (linkSink lib.types.nonEmptyStr {
                enable = lib.mkOption {
                  type = lib.types.bool;
                  default = true;
                };
              }) { };
              activation = sink (lib.types.attrsOf lib.types.raw) { };
              homeDirectory = lib.mkOption { type = lib.types.str; };
            };
            options.assertions = sink (lib.types.listOf lib.types.raw) [ ];
            config._module.args.pkgs = pkgs;
          }
        ]
        ++ modules;
      };

  # `home` is the `home` settings, or a whole module when it is a function.
  hmConfig =
    home:
    (homeModuleEval {
      inherit pkgs;
      self.packages.${pkgs.stdenv.hostPlatform.system}.default = package;
      modules = [
        { home.homeDirectory = lib.mkDefault "/home/probe"; }
        (if builtins.isFunction home then home else { inherit home; })
      ];
    }).config;

  # An evaluated home-manager configuration's entries' DESIRED, by the path of
  # their BASE links.
  homeBaseLinks =
    config:
    lib.listToAttrs (
      map (drv: lib.nameValuePair drv.baseLinkPath drv.desired) (
        lib.concatMap lib.attrValues (lib.attrValues config.home.managed.reconcilers)
      )
    );

  # The start of a script that runs a home-manager configuration's activation:
  # its state directory in the build directory, a stub `nix-store` first on PATH
  # that makes the link and logs the call (never the real one, which would
  # register a garbage collector root), and home-manager's own `run`.
  homeActivationContext = ''
    export XDG_STATE_HOME=$PWD/state PATH=${pkgs.writeShellScriptBin "nix-store" ''
      echo "$*" >> nix-store.log
      [[ $1 == --realise && $3 == --add-root ]] || exit 1
      mkdir -p "$(dirname "$4")"
      ln -sfn "$2" "$4"
      echo "$4"
    ''}/bin:$PATH
    run() {
      if [[ -v DRY_RUN ]]; then
        echo "$@"
      else
        "$@"
      fi
    }
  '';

  # The messages of the assertions that fail for a configuration.
  failedAssertions = config: map (a: a.message) (builtins.filter (a: !a.assertion) config.assertions);

  # Linux's `pgrep`, answering `STUB_FIRST` for `MeetingBar` and `STUB_SECOND` for any
  # other name, and logging each call.
  stubPgrep = pkgs.writeShellScriptBin "pgrep" ''
    echo "$*" >> "$STUB_DIR/pgrep.log"
    case "$3" in
      MeetingBar) exit "$STUB_FIRST" ;;
      *) exit "$STUB_SECOND" ;;
    esac
  '';

  # A system module over plain sinks for the options both system platforms write,
  # and `platformSinks` (`nixosSinks` or `darwinSinks`) for its platform's own.
  # module-snapshot.nix uses it too, with its own `pkgs`.
  systemSinkEval =
    {
      pkgs,
      platformSinks,
      modules,
    }:
    lib.evalModules {
      modules = [
        {
          options = {
            system.activationScripts = sink (lib.types.attrsOf lib.types.raw) { };
            assertions = sink (lib.types.listOf lib.types.raw) [ ];
            warnings = sink (lib.types.listOf lib.types.str) [ ];
            environment.etc = sink (linkSink lib.types.str { }) { };
          };
          config._module.args.pkgs = pkgs;
        }
        # NixOS's own `utils`, which nixos.nix hands the system module.
        (
          { config, ... }:
          {
            _module.args.utils = import "${pkgs.path}/nixos/lib/utils.nix" { inherit lib config pkgs; };
          }
        )
        { options = platformSinks; }
      ]
      ++ modules;
    };

  nixosSinks.systemd = {
    services = sink (lib.types.attrsOf lib.types.anything) { };
    packages = sink (lib.types.listOf lib.types.package) [ ];
    # A service with no `User=`, whose merge therefore runs as whoever starts it.
    package = sink lib.types.raw (pkgs.writeShellScriptBin "systemctl" "echo User=");
  };

  darwinSinks.system.primaryUser = sink (lib.types.nullOr lib.types.str) null;

  # Where a test keeps the BASE links the system modules keep under
  # /nix/var/nix/gcroots: relative, so in the build directory of whatever runs
  # the script, never the real one.
  testBaseRoot = {
    environment.managed.baseRoot = lib.mkDefault "gcroots";
  };

  # A system module evaluated with `managed` as its `environment` settings, or as a
  # whole module when it is a function, over the NixOS sinks.
  systemModuleConfig =
    module: managed:
    (systemSinkEval {
      inherit pkgs;
      platformSinks = nixosSinks;
      modules = [
        module
        testBaseRoot
        (if builtins.isFunction managed then managed else { environment = managed; })
      ];
    }).config;

  # The system module's activation script, from a real evaluation of
  # `lib/system.nix`, so what runs is the wiring around the shared reconcile
  # bodies: the BASE links, their sweep and the failure handling.
  systemConfig = systemModuleConfig (
    { config, ... }:
    {
      imports = [
        (import ../lib/system.nix {
          inherit config lib pkgs;
          defaultPackage = package;
          platformBuilder =
            { format, ... }:
            {
              inherit (format) builder;
              args = { };
            };
        }).module
      ];
    }
  );

  # The NixOS module itself, wired into activation as nixos.nix wires it.
  nixosConfig = systemModuleConfig {
    imports = [
      (import ../nixos.nix {
        self.packages.${pkgs.stdenv.hostPlatform.system}.default = package;
      })
    ];
    # As `testBaseRoot`, for an entry whose `source` is outside the store.
    config.environment.managed.runtimeBaseRoot = "runtime-base";
  };

  # What the NixOS module's own definitions are tagged with, so module-snapshot.nix can
  # tell them from every other module's.
  moduleFile = "config-graft-module";

  # The NixOS module inside a real x86_64-linux NixOS evaluation with `modules`.
  # Only evaluated, never built. module-snapshot.nix uses it too, with its own stand-in
  # package.
  nixosEval =
    {
      pkgs,
      self,
      modules,
    }:
    import "${pkgs.path}/nixos/lib/eval-config.nix" {
      system = "x86_64-linux";
      modules = [
        {
          _file = moduleFile;
          imports = [ (import ../nixos.nix { inherit self; }) ];
        }
        {
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "/dev/null";
            fsType = "ext4";
          };
          system.stateVersion = "25.11";
        }
      ]
      ++ modules;
    };

  realNixosConfig =
    module:
    (nixosEval {
      inherit pkgs;
      self.packages.x86_64-linux.default = package;
      modules = [ module ];
    }).config;

  # The script before and after the headline activation-script.nix gives `etc`.
  splitAtEtc =
    script:
    let
      parts = lib.splitString "#### Activation script snippet etc:" (
        builtins.unsafeDiscardStringContext script
      );
    in
    {
      count = builtins.length parts;
      before = builtins.head parts;
      after = lib.last parts;
    };

  formatsByName = configGraftLib.formats;

  # The per-entry guards of one format's hand-built entries, as a list of the
  # messages of the assertions that *failed* -- empty means they are accepted.
  assertionFailures =
    {
      entries,
      formatName ? "plist",
      darwin ? true,
    }:
    let
      format = {
        name = formatName;
        optionName = "managed${lib.toUpper (builtins.substring 0 1 formatName)}${
          builtins.substring 1 (-1) formatName
        }";
      };
    in
    map (a: a.message) (
      builtins.filter (a: !a.assertion) (
        lib.concatLists (
          lib.mapAttrsToList (
            name: overrides:
            (fileReconciler {
              inherit lib format name;
              pkgs = hostPkgs darwin;
              option = "home.${format.optionName}";
              entry = entry overrides;
              target = "/target";
            }).assertions
          ) entries
        )
      )
    );

  # A settings value carrying the ESC 0x1B separator, built via fromJSON so no
  # control byte appears in this file.
  escSettings = {
    NSUserKeyEquivalents = {
      "${builtins.fromJSON ''"\u001b"''}Window" = "@~n";
    };
  };

  # What the drop-ins the reconcilers give `unit` hold, in systemd's order (by
  # file name): their `ExecStartPre` lines, how many triggers, and whether systemd
  # reads each after NixOS's `overrides.conf`. A line names its program by the
  # store path behind its place in `/etc`, which a test can run.
  systemdUnitDropInsOf =
    config: unit:
    let
      systemdUnitDropIns = lib.sortOn (systemdUnitDropIn: systemdUnitDropIn.file) (
        builtins.filter (systemdUnitDropIn: systemdUnitDropIn != null && systemdUnitDropIn.unit == unit) (
          map (package: package.systemdUnitDropIn or null) config.systemd.packages
        )
      );
      lines = lib.concatMap (
        systemdUnitDropIn: lib.splitString "\n" systemdUnitDropIn.text
      ) systemdUnitDropIns;
      values = key: map (lib.removePrefix "${key}=") (builtins.filter (lib.hasPrefix "${key}=") lines);
    in
    assert lib.assertMsg (systemdUnitDropIns != [ ]) "no config-graft drop-in for ${unit}";
    {
      sortsAfterOverrides = builtins.all (
        systemdUnitDropIn: builtins.lessThan "overrides.conf" systemdUnitDropIn.file
      ) systemdUnitDropIns;
      files = map (systemdUnitDropIn: systemdUnitDropIn.file) systemdUnitDropIns;
      preStartLines = map (lib.replaceStrings
        [ "/etc/config-graft/start/" ]
        [ "${config.environment.etc."config-graft/start".source}/" ]
      ) (values "ExecStartPre");
      triggers = builtins.length (values "X-ConfigGraft-Triggers");
    };
in
{
  inherit
    configGraftLib
    entry
    filledEntry
    testPlatform
    fileReconciler
    fileReconcile
    directoryReconciler
    directoryReconcile
    hostPkgs
    reconcilerOn
    reconcilerOf
    resolvedEntry
    resolvedEntryOf
    stubDefaults
    scenario
    sink
    linkSink
    homeModuleEval
    hmConfig
    homeBaseLinks
    homeActivationContext
    testBaseLink
    setBase
    testBaseRoot
    failedAssertions
    stubPgrep
    systemSinkEval
    nixosSinks
    darwinSinks
    systemModuleConfig
    systemConfig
    nixosConfig
    moduleFile
    nixosEval
    realNixosConfig
    splitAtEtc
    formatsByName
    assertionFailures
    escSettings
    systemdUnitDropInsOf
    ;
}
