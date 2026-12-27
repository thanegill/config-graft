# NixOS module: declaratively manage system-level config files an application owns
# and writes to itself, via `environment.managed{Json,Plist,Yaml,Toml,Xml}`. The
# system module is shared (./lib/system.nix); this file wires activation the NixOS
# way, a named `config-graft` activation script run via the activation topological
# sort. The flake applies it with `self` so the default package is this flake's
# own build, so no overlay or `PATH` entry is needed.
#
# It imports what NixOS shares with nix-darwin (./lib/system.nix) and adds what
# only NixOS has beside it, by ordinary module merging:
# - the options of an entry tied to a systemd unit (`unitOptions`: `systemdService`,
#   `createIfMissing`), declared by declaring each `environment.managed<Format>`
#   option again with this submodule, which merges with the shared one. Such an
#   entry is merged at each start of that unit, before its app reads the file, and
#   restarts the unit when the entry changes, through a drop-in its reconciler
#   holds, in `systemd.packages`;
# - every entry's reconciler builder (`reconciler/platforms/`, picked by
#   `platformBuilder`, its unit options mapped to its arguments): Linux's, or
#   `mkSystemdReconciler` for a file entry tied to a service;
# - the checks on unit entries.
{ self }:
{
  config,
  lib,
  pkgs,
  utils,
  ...
}:
let
  configGraftLib = import ./lib { inherit lib pkgs; };

  # Whether activation is `nixos-rebuild dry-activate`, as NixOS tells its
  # snippets.
  dryActivate = ''[[ "''${NIXOS_ACTION-}" == dry-activate ]]'';
  formats = lib.attrValues configGraftLib.formats;

  # The options of an entry tied to a systemd unit, a module declaring each
  # `environment.managed<Format>` option again, whose entries merge with the
  # shared ones.
  unitOptions =
    format:
    configGraftLib.entryOptionsModule "environment" format.optionName (
      { config, ... }:
      {
        options = {
          systemdService = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            example = "home-assistant";
            description = ''
              The systemd service that owns {option}`target`, without
              `.service`, for an app that keeps its configuration in memory and
              rewrites the whole file. The entry is then merged at every start of
              that service, before the app reads the file, and never during
              activation; a change to the entry restarts the service, and an update
              of config-graft alone does not. All of it is
              in a systemd drop-in
              ({file}`<name>.service.d/zz-config-graft-<format>-<entry>.conf`)
              the entry's reconciler holds.

              An `ExecStartPre`, after the service's own `preStart`, runs the
              entry's reconciler as root, and config-graft itself as the
              service's user, with its groups and no capabilities, so a file it
              creates belongs to that user. A failed merge fails the start.

              The step runs as root with the service's environment. Keep an
              {option}`EnvironmentFile` where the service's user can't change or
              replace it: whoever can write that file can run commands as root at
              the next start.

              The step runs outside the service's sandbox but sees its mounts, so
              the start fails when one hides {file}`/nix/var/nix/gcroots`, where
              BASE is kept, and the build fails for a service that runs in a root
              directory of its own.

              {option}`source` may then name an absolute path outside the store,
              such as a rendered sops-nix template, which root reads, so any
              service can use one only root can read. Its BASE, which has no
              store path to link, is a copy in {file}`/var/lib/config-graft`,
              which only root can read. A change to such a file restarts nothing
              by itself; have its producer restart the service (sops-nix's
              `restartUnits`).

              A missing target is left for the app to create unless
              {option}`createIfMissing` is set, and {option}`skipIfRunning` does
              not apply. A name NixOS does not define gets a drop-in for no
              service, and the build warns. See the module docs for a service
              that a switch only reloads or leaves running.
            '';
          };

          createIfMissing = lib.mkOption {
            type = lib.types.bool;
            default = config.systemdService == null;
            defaultText = lib.literalExpression "systemdService == null";
            description = ''
              Whether a missing or empty {option}`target` is created from
              DESIRED. When false the merge is skipped, with a log line, and the
              app creates the file: an entry with {option}`systemdService` is
              merged at the next start of the service, one without it at the next
              activation. Use it for a file only the app may create, such as Home
              Assistant's {file}`.storage` files.
            '';
          };
        };
      }
    );

  systemModule = import ./lib/system.nix {
    inherit config lib pkgs;
    defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
    # An entry's builder over its format's: Linux's, but for a file entry tied to a
    # `systemdService`, which takes NixOS's own, with its options mapped to the
    # arguments. Each reports a dry run in the "would ..." words of NixOS's own dry
    # activation.
    platformBuilder =
      { entry, format, ... }:
      let
        inherit (configGraftLib.reconciler) withLinux mkSystemdReconciler;
        dryRunPrefix = "config-graft: would run ";
      in
      if (entry.systemdService or null) == null || (entry.cfprefsdDomain or null) != null then
        {
          builder = withLinux format.builder;
          args = { inherit dryRunPrefix; };
        }
      else
        {
          builder = mkSystemdReconciler;
          args = {
            inherit dryRunPrefix;
            systemd = config.systemd.package;
            inherit (utils) escapeSystemdExecArgs;
            startDirectory = "/etc/${startDirectory}";
            inherit (config.environment.managed) baseRoot runtimeBaseRoot;
            unit = entry.systemdService;
            # As written, `_keep` markers included.
            desiredFrom =
              if entry.source != null then { inherit (entry) source; } else { inherit (entry) settings; };
          };
        };
  };

  inherit (systemModule) activeEntries unitEntries;

  # The name under `/etc` of the programs the units' starts run.
  startDirectory = "config-graft/start";

  # Every declared entry tied to a unit, active or not: each reconciler holds its
  # own drop-in for its unit, so one that went inactive keeps a drop-in, now
  # without triggers, whose change restarts the unit. Nothing goes into
  # `systemd.services`, so an entry's `settings` may read any of it, its own
  # unit's included.
  unitReconcilers = builtins.filter (drv: drv ? systemdUnitDropIn) (
    map (e: e.drv) systemModule.declaredEntries
  );

  declaredUnits = lib.unique (map (drv: drv.unit) unitReconcilers);

  # The `serviceConfig` the configuration gives a unit: an instance's (`app@one`)
  # is its template's (`app@`) when it has no definition of its own, and its own on
  # top of its template's when that is only a drop-in.
  serviceConfigOf =
    unit:
    let
      inherit (config.systemd) services;
      template = builtins.match "([^@]+@).+" unit;
      templateConfig =
        if template == null then { } else services.${builtins.head template}.serviceConfig or { };
      own = services.${unit} or { overrideStrategy = "asDropin"; };
    in
    lib.optionalAttrs (own.overrideStrategy or null == "asDropin") templateConfig
    // own.serviceConfig or { };

  # The setting that gives a unit a root of its own, or null. A `+` step skips the
  # sandbox but not that, and the root holds neither the step's program nor BASE.
  ownRootOf =
    serviceConfig:
    if unitOptionEnabled (serviceConfig.RootDirectoryStartOnly or false) then
      null
    else
      lib.findFirst (key: builtins.match "/*" (toString (serviceConfig.${key} or "")) == null) null [
        "RootDirectory"
        "RootImage"
        "RootMStack"
      ];

  # Whether a unit setting is a systemd boolean that is on (`parse_boolean`).
  unitOptionEnabled =
    value:
    builtins.elem (lib.toLower (toString value)) [
      "1"
      "yes"
      "y"
      "true"
      "t"
      "on"
    ];
in
{
  imports = [ systemModule.module ] ++ map unitOptions formats;

  options.environment.managed.runtimeBaseRoot = lib.mkOption {
    type = lib.types.str;
    default = "/var/lib/config-graft/base";
    internal = true;
    description = ''
      The directory only root can read that holds the BASE of each entry with
      `systemdService` whose `source` is outside the store. An option only so
      that this flake's tests can keep theirs elsewhere.
    '';
  };

  config = lib.mkMerge [
    {
      # Always, with no entry too, to forget the removed ones.
      #
      # `nixos-rebuild dry-activate` runs it too (`supportsDryActivation`), and
      # it then changes nothing: every program takes `--dry-run`
      # (`managed.dryRunCondition`) and says what it would do, and the sweep of
      # removed entries' BASE is only reported.
      system.activationScripts.config-graft = {
        deps = [ "etc" ];
        supportsDryActivation = true;
        text = "${systemModule.activationScript}\n";
      };

      environment.managed.dryRunCondition = dryActivate;

      # Each unit entry's restart trigger and merge.
      systemd.packages = unitReconcilers;

      # The programs those merges are, by a path that stays the same when one is
      # rebuilt. One fixed name, since an entry may read `environment.etc`.
      environment.etc.${startDirectory} = {
        enable = unitReconcilers != [ ];
        source = pkgs.linkFarm "config-graft-start" (
          lib.listToAttrs (
            map (e: lib.nameValuePair e.drv.systemdUnitDropIn.program "${e.drv}/bin/reconcile") unitEntries
          )
        );
      };

      # A warning, not an assertion: a unit from `systemd.packages` with only
      # NixOS overrides has no `ExecStart` here either, and works.
      warnings = map (unit: ''
        `systemdService = "${unit}"` names a service with no ExecStart in this
        configuration, so its drop-in may apply to no unit, and its entries are
        then never merged. Ignore this if `${unit}` comes from
        `systemd.packages`.
      '') (builtins.filter (unit: !(serviceConfigOf unit ? ExecStart)) declaredUnits);
    }

    (lib.mkIf (activeEntries != [ ]) {
      assertions =
        lib.concatMap (e: [
          {
            assertion = !(lib.hasSuffix ".service" e.drv.unit);
            message = ''
              ${e.option}."${e.name}".systemdService is
              `${e.drv.unit}`; name the service without `.service`.
            '';
          }
          {
            assertion = !(lib.hasSuffix "@" e.drv.unit);
            message = ''
              ${e.option}."${e.name}".systemdService is
              `${e.drv.unit}`, a template, which never starts itself; name an
              instance of it, such as `${e.drv.unit}one`.
            '';
          }
          {
            assertion = e.drv.skipIfRunning == [ ];
            message = ''
              ${e.option}."${e.name}" sets both `systemdService` and
              `skipIfRunning`; such an entry is merged while its app is
              stopped. Drop `skipIfRunning`.
            '';
          }
        ]) unitEntries
        ++ map (
          e:
          let
            ownRoot = ownRootOf (serviceConfigOf e.drv.unit);
          in
          {
            assertion = ownRoot == null;
            message = ''
              ${e.option}."${e.name}" is merged at the start of
              `${e.drv.unit}`, whose ${ownRoot} gives it a root of its own,
              without the programs the merge runs and what it recorded. Drop that
              setting, or set `RootDirectoryStartOnly = true`, which
              confinement.enable does not allow.
            '';
          }
        ) unitEntries;
    })
  ];
}
