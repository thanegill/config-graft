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
              activation; a change to the entry restarts the service. All of it is
              in a systemd drop-in
              ({file}`<name>.service.d/zz-config-graft-<format>-<entry>.conf`)
              the entry's reconciler holds.

              An `ExecStartPre`, after the service's own `preStart`, runs
              config-graft as the service's user, with DESIRED from
              `LoadCredential`, and a second one, as root, records what it applied
              as BASE. A failed merge fails the start. A service that hides
              {file}`/nix/var/nix/gcroots` from its processes, or runs in a root
              directory of its own, fails the build, since BASE is kept there.

              {option}`source` may then name an absolute path outside the store,
              such as a rendered sops-nix template. The file reaches the service
              as a credential, so one only root can read works for any user, and
              its BASE, which has no store path to link, is a copy kept beside
              {option}`target`, as `.<name>.config-graft-base`. A change to such a
              file restarts nothing by itself; have its producer restart the
              service (sops-nix's `restartUnits`).

              A missing target is left for the app to create unless
              {option}`createIfMissing` is set, and {option}`skipIfRunning` does
              not apply. A name NixOS does not define gets a drop-in for no
              service, and the build warns. See the module docs for what
              `reloadIfChanged`, `PermissionsStartOnly` or a change of static
              `User=` does.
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
    # arguments (its credential is named by a hash of its name). Each reports a dry
    # run in the "would ..." words of NixOS's own dry activation.
    platformBuilder =
      {
        name,
        entry,
        format,
      }:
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
            inherit (config.environment.managed) baseRoot;
            unit = entry.systemdService;
            # As written, `_keep` markers included.
            desiredFrom =
              if entry.source != null then { inherit (entry) source; } else { inherit (entry) settings; };
            credentialId = "config-graft-${format.name}-${
              builtins.substring 0 16 (builtins.hashString "sha256" name)
            }";
          };
        };
  };

  inherit (systemModule) activeEntries unitEntries;

  # Every entry that keeps its BASE at `basePath`: a runtime `source`'s.
  basePathEntries = builtins.filter (e: e.drv.basePath != null) unitEntries;

  # Every declared entry tied to a unit, active or not: each reconciler holds its
  # own drop-in for its unit, so one that went inactive keeps a drop-in, now
  # without triggers, whose change restarts the unit. Nothing goes into
  # `systemd.services`, so an entry's `settings` may read any of it, its own
  # unit's included.
  unitReconcilers = builtins.filter (drv: drv ? systemdUnitDropIn) (
    map (e: e.drv) systemModule.declaredEntries
  );

  declaredUnits = lib.unique (map (drv: drv.unit) unitReconcilers);

  # A unit as the configuration defines it, an instance (`app@one`) that has no
  # definition of its own as its template (`app@`).
  serviceOf =
    unit:
    let
      inherit (config.systemd) services;
      template = builtins.match "([^@]+@).+" unit;
    in
    services.${unit} or (if template == null then { } else services.${builtins.head template} or { });

  inherit (config.environment.managed) baseRoot;

  # Whether an entry's unit runs in nixpkgs' `confinement` chroot.
  confined = e: (serviceOf e.drv.unit).confinement.enable or false;

  # The words of a unit setting, given as one string or a list of them.
  words =
    value:
    builtins.filter (word: word != "") (
      lib.concatMap (line: lib.splitString " " (toString line)) (lib.toList value)
    );

  # The setting of a unit that keeps `baseRoot` from its start, or null: a root of
  # its own, an inaccessible path over it, under which systemd mounts nothing, or
  # whatever else is mounted at the deepest path that covers it. There, only a
  # writable bind of the path to itself shows it.
  hidesBaseRoot =
    serviceConfig:
    let
      covers = path: path == "/" || path == baseRoot || lib.hasPrefix "${path}/" baseRoot;
      # As systemd simplifies a path: no trailing or doubled `/`, and no `.`.
      simplified =
        path:
        "/"
        + lib.concatStringsSep "/" (
          builtins.filter (part: part != "" && part != ".") (lib.splitString "/" path)
        );
      clean = path: lib.removePrefix "+" (lib.removePrefix "-" path);
      mountsOf =
        key: parse:
        map (word: { inherit key; } // parse (lib.splitString ":" (clean word))) (
          words (serviceConfig.${key} or [ ])
        );
      bind =
        writable: parts:
        let
          source = simplified (builtins.head parts);
          path = if builtins.length parts > 1 then simplified (builtins.elemAt parts 1) else source;
        in
        {
          inherit path;
          shows = writable && path == source;
        };
      at = parts: bind false [ (builtins.head parts) ];
      mounts = builtins.filter (mount: covers mount.path) (
        mountsOf "TemporaryFileSystem" at
        ++ mountsOf "BindReadOnlyPaths" (bind false)
        ++ mountsOf "BindPaths" (bind true)
      );
      depth = mount: builtins.stringLength mount.path;
      deepest = lib.foldl' lib.max 0 (map depth mounts);
      hiding =
        builtins.filter (mount: covers mount.path) (mountsOf "InaccessiblePaths" at)
        ++ builtins.filter (mount: depth mount == deepest && !mount.shows) mounts;
      ownRoot =
        lib.findFirst
          (
            key:
            !(builtins.elem (serviceConfig.${key} or null) [
              null
              ""
              "/"
            ])
          )
          null
          [
            "RootDirectory"
            "RootImage"
          ];
    in
    if ownRoot != null && !(unitOptionEnabled (serviceConfig.RootDirectoryStartOnly or false)) then
      ownRoot
    else if hiding != [ ] then
      (builtins.head hiding).key
    else
      null;

  # Whether a unit setting is a systemd boolean that is on.
  unitOptionEnabled =
    value:
    builtins.elem value [
      true
      "yes"
      "true"
      "on"
      "1"
    ];
in
{
  imports = [ systemModule.module ] ++ map unitOptions formats;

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

      # A warning, not an assertion: a unit from `systemd.packages` with only
      # NixOS overrides has no `ExecStart` here either, and works.
      warnings = map (unit: ''
        `systemdService = "${unit}"` names a service with no ExecStart in this
        configuration, so its drop-in may apply to no unit, and its entries are
        then never merged. Ignore this if `${unit}` comes from
        `systemd.packages`.
      '') (builtins.filter (unit: !(((serviceOf unit).serviceConfig or { }) ? ExecStart)) declaredUnits);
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
        # Confinement binds into its chroot only what the unit's own options
        # name, never the drop-in's `ExecStartPre`.
        ++ map (e: {
          assertion = !(confined e);
          message = ''
            ${e.option}."${e.name}" is merged at the start of
            `${e.drv.unit}`, which sets confinement.enable: its chroot holds only
            what the unit's own options name, so the merge could not run. Turn
            confinement off.
          '';
        }) unitEntries
        # The merge reads its BASE link as the unit's user, and the step after it
        # writes the link as root, but in the unit's own view of the file system.
        # A confined unit's is hidden too, which the check above has said.
        ++ map (
          e:
          let
            hiding = hidesBaseRoot ((serviceOf e.drv.unit).serviceConfig or { });
          in
          {
            assertion = hiding == null;
            message = ''
              ${e.option}."${e.name}" is merged at the start of
              `${e.drv.unit}`, whose ${toString hiding} hides or replaces
              `${baseRoot}`, where the entry's BASE is kept, so nothing dropped
              from the entry would ever be pruned. Drop that setting, or, for a
              mount over it, bind it back with `BindPaths = [ "${baseRoot}" ]`.
            '';
          }
        ) (builtins.filter (e: !(confined e)) unitEntries)
        ++ map (e: {
          assertion = !(builtins.elem e.drv.basePath (map (other: other.drv.target) activeEntries));
          message = ''
            `${e.drv.basePath}`, where ${e.option}."${e.name}" keeps the BASE
            of its runtime `source`, is also the target of a managed entry.
            Give that entry another target.
          '';
        }) basePathEntries;
    })
  ];
}
