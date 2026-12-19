# NixOS module: declaratively manage system-level config files an application owns
# and writes to itself, via `environment.managed{Json,Plist,Yaml,Toml}`. The system
# module is shared (./lib/system.nix); this file wires activation the NixOS way, a
# named `config-graft` activation script run via the activation topological sort.
# The flake applies it with `self` so the default package is this flake's own
# build, so no overlay or `PATH` entry is needed.
#
# The snippets share the activate script's shell, so `config-graft-etc-static`,
# which `etc` waits for, records where /etc/static points before `etc` repoints it
# at this generation, and the reconcile reads that as its BASE root. Under an
# overlay /etc there is no /etc/static and the record stays empty.
#
# It imports what NixOS shares with nix-darwin (./lib/system.nix) and adds what
# only NixOS has beside it, by ordinary module merging:
# - the options of an entry tied to a systemd unit (`unitOptions`: `systemdService`,
#   `mode`, `createIfMissing`, `basePath`, `unprunedSettings`), declared by
#   declaring each `environment.managed<Format>` option again with this submodule,
#   which merges with the shared one. Such an entry is merged only while that
#   unit is stopped, in activation or in the unit's start path (`mode`), and
#   restarts the unit when its DESIRED changes, through a drop-in its reconciler
#   holds, in `systemd.packages`;
# - every entry's reconciler builder (`reconciler/platforms/`, picked by
#   `platformBuilder`, its unit options mapped to its arguments): Linux's for
#   every entry, `mkSystemdReconciler` for a byte-format file entry, and
#   `mkStartPathReconciler` for a `"startPath"` entry;
# - the BASE tree in /etc (`/etc/config-graft`), the start-path seeds, and the
#   checks on unit entries.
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
  inherit (import ../lib/attrsets.nix { inherit lib; }) overlappingKeys;
  formats = lib.attrValues configGraftLib.formats;

  seedRoot = "/run/config-graft/seeds";

  scripts = import ../reconciler/scripts {
    inherit pkgs;
    runSpecs = false;
  };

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
              rewrites the whole file. The entry is then merged only while that
              unit is stopped, where {option}`mode` says, and a change to a
              DESIRED in the store restarts the unit, through a systemd drop-in
              ({file}`<name>.service.d/zz-config-graft-<format>-<entry>.conf`)
              the entry's reconciler holds.
              A missing target is left for the app to create unless
              {option}`createIfMissing` is set, and {option}`whileRunning` does
              not apply. A name NixOS does not define gets a drop-in for no
              service, and the build warns. See the module docs for what moving
              an entry into or out of `"startPath"`, `reloadIfChanged`,
              `PermissionsStartOnly` or a change of static `User=` does.
            '';
          };

          mode = lib.mkOption {
            type = lib.types.enum [
              "activation"
              "startPath"
            ];
            default = "activation";
            example = "startPath";
            description = ''
              Where an entry with {option}`systemdService` is merged. Ignored
              without {option}`systemdService`, and `"startPath"` without it
              fails the build.

              - `"activation"`: during system activation, as root, with BASE
                kept in the generation. switch-to-configuration stops a unit
                whose DESIRED changed before activation and starts it after, so
                the unit must keep `stopIfChanged` and `restartIfChanged` true
                and `reloadIfChanged` false (asserted).
                While the unit is running, on a switch that changed nothing for
                it, the entry is left alone; a boot merges it before the unit
                starts. A unit with `DynamicUser`, or a {option}`target` under
                the unit's `StateDirectory`, `RuntimeDirectory`,
                `CacheDirectory` or `LogsDirectory`, fails the build: systemd
                sets those up for the unit at its start.
              - `"startPath"`: at every start of the unit. An `ExecStartPre`,
                after the unit's own `preStart`, runs config-graft as the unit's
                user, with DESIRED from `LoadCredential` and {option}`basePath`
                as BASE, which it replaces only after a merge succeeds. A failed
                merge fails the start. A {option}`source` outside the store
                needs this mode.

              With {option}`systemdService` set and `"startPath"`,
              {option}`source` may name an absolute path outside the store,
              such as a rendered sops-nix template. The file reaches the unit as
              a credential, so one only root can read works for any unit user,
              and its BASE is kept at {option}`basePath`. A change to such a
              file restarts nothing by itself; have its producer restart the
              unit (sops-nix's `restartUnits`).
            '';
          };

          createIfMissing = lib.mkOption {
            type = lib.types.bool;
            default = config.systemdService == null;
            defaultText = lib.literalExpression "systemdService == null";
            description = ''
              Whether a missing or empty {option}`target` is created from
              DESIRED. When false the merge is skipped, with a log line, and the
              app creates the file: an entry with {option}`systemdService`
              merges at the next start of the unit (`"startPath"`), or at the
              next activation that finds the unit stopped (`"activation"`: a
              switch that changes the entry's DESIRED, or a boot); an entry
              without it, at the next activation. Use it for a file only the app
              may create, such as Home Assistant's {file}`.storage` files. In
              `"activation"` a file created here is created by root.
            '';
          };

          basePath = lib.mkOption {
            type = lib.types.str;
            default = "${dirOf config.target}/.${baseNameOf config.target}.config-graft-base";
            defaultText = lib.literalExpression ''"''${dirOf target}/.''${baseNameOf target}.config-graft-base"'';
            description = ''
              For an entry merged in its {option}`systemdService`'s start path
              ({option}`mode` `"startPath"`), where the last applied DESIRED is
              kept: the BASE the next start prunes against, written (mode 0600,
              as the unit's user) only after a merge succeeds. It holds what
              DESIRED held, secrets from a runtime {option}`source` included, so
              keep it beside {option}`target`, which holds them too. An entry
              merged in activation reads it as well: once the entry has left
              `"startPath"`, the next activation takes it as BASE and deletes
              it after that merge succeeds. Removing the entry leaves it there,
              to delete by hand.
            '';
          };

          unprunedSettings = lib.mkOption {
            type = config.format.type;
            default = { };
            example = {
              providers."spotify--abc" = {
                domain = "spotify";
                instance_id = "spotify--abc";
              };
            };
            description = ''
              With {option}`systemdService` set, ${format.name} data written at
              every merge but never recorded in BASE, so it is never pruned:
              dropping a key here leaves it in {option}`target` as last written.
              For keys an app cannot load a record without, such as the identity
              fields of a provider entry, which a prune of the record's other
              fields must not take with them. Dropping the whole record from both
              this and {option}`settings` leaves it holding these keys alone, so
              the app then sees it with its defaults.

              It is merged second, after {option}`settings` or
              {option}`source`, with `--no-prune` and no BASE. A key must not
              appear in both; an assertion refuses one that does in
              {option}`settings` (a runtime {option}`source` is not checked,
              and there this value wins at every start).
            '';
          };
        };
      }
    );

  systemModule = import ./lib/system.nix {
    inherit config lib pkgs;
    defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
    # An entry's builder over its format's: Linux's, or for a file entry with
    # unit options `mkSystemdReconciler`, its unit options mapped to its
    # arguments (an entry is tied to `systemdService`, null for none, and its
    # credentials and seed are named by a hash of its name), and
    # `mkStartPathReconciler` for a `"startPath"` entry.
    platformBuilder =
      {
        name,
        entry,
        format,
      }:
      let
        inherit (configGraftLib.reconciler)
          withLinux
          withNixosDryActivate
          mkSystemdReconciler
          mkStartPathReconciler
          ;
        unprunedSettings = entry.unprunedSettings or { };
        startPath = (entry.systemdService or null) != null && (entry.mode or "activation") == "startPath";
      in
      if entry ? systemdService && (entry.cfprefsdDomain or null) == null then
        {
          builder = if startPath then mkStartPathReconciler else mkSystemdReconciler;
          args = {
            systemd = config.systemd.package;
            inherit (utils) escapeSystemdExecArgs;
            inherit seedRoot;
            unit = entry.systemdService;
            inherit (entry) basePath;
            credentialId = "config-graft-${format.name}-${
              builtins.substring 0 16 (builtins.hashString "sha256" name)
            }";
            unprunedDesired =
              if unprunedSettings == { } then
                null
              else
                configGraftLib.mkDesired {
                  inherit format;
                  name = "${name}-unpruned";
                  entry = entry // {
                    source = null;
                    settings = unprunedSettings;
                  };
                };
          }
          // lib.optionalAttrs startPath { inherit (scripts) config-graft-start-path-seed; };
        }
      else
        {
          builder = withNixosDryActivate (withLinux format.builder);
          args = { };
        };
  };

  inherit (systemModule) activeEntries activationEntries unitEntries;

  unitOf = e: e.drv.unit or null;

  # Every entry whose `basePath` is read: a start-path entry's, and the one
  # activation takes as BASE once an entry has left the start path.
  basePathEntries = builtins.filter (
    e: !(e.drv.isDomain or false) && (e.drv.basePath or null) != null
  ) activeEntries;

  # Every declared entry tied to a unit, active or not: each reconciler holds its
  # own drop-in for its unit, so one that went inactive keeps a drop-in, now
  # without triggers, whose change restarts the unit. Nothing goes into
  # `systemd.services`, so an entry's `settings` may read any of it, its own
  # unit's included.
  unitReconcilers = map (e: e.drv) (
    builtins.filter (e: unitOf e != null) systemModule.declaredEntries
  );

  declaredUnits = lib.unique (map (drv: drv.unit) unitReconcilers);

  serviceOf = unit: config.systemd.services.${unit} or { };

  # The directories systemd sets up for a unit at its start (and, for
  # `RuntimeDirectory`, removes at its stop), each under its fixed root; a
  # `DynamicUser` unit's state, cache and logs live under `private/` behind a link.
  unitDirectories =
    serviceConfig:
    lib.concatMap
      (
        { key, root }:
        map (dir: "${root}/${dir}") (
          builtins.filter (dir: dir != "") (
            map (spec: builtins.head (lib.splitString ":" spec)) (
              lib.concatMap (lib.splitString " ") (lib.toList (serviceConfig.${key} or [ ]))
            )
          )
        )
      )
      [
        {
          key = "StateDirectory";
          root = "/var/lib";
        }
        {
          key = "StateDirectory";
          root = "/var/lib/private";
        }
        {
          key = "RuntimeDirectory";
          root = "/run";
        }
        {
          key = "CacheDirectory";
          root = "/var/cache";
        }
        {
          key = "CacheDirectory";
          root = "/var/cache/private";
        }
        {
          key = "LogsDirectory";
          root = "/var/log";
        }
        {
          key = "LogsDirectory";
          root = "/var/log/private";
        }
      ];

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
    # Outside any condition on the entries, which reads every entry's `active`: an
    # entry whose `source` or `settings` reads `environment.etc` would otherwise
    # recurse into itself while `environment.etc`'s names are worked out. Always
    # there, even with no entries: an empty one still marks a generation activated
    # with no entries.
    { environment.etc.config-graft.source = "${systemModule.baseTree}/config-graft"; }

    {
      # Where BASE is read from: the first root that applies, of the last
      # activated generation's etc tree (`$2`, the /etc/static record, when it
      # holds `config-graft`), the previous toplevel at `/run/current-system`, the
      # system profile, then the generation being activated (`$1`), since NixOS
      # also activates at boot, before `/run/current-system` exists.
      environment.managed.previousBaseRoot = ''
        _activatedRoot=''${1-}
        _etcStatic=''${2-}
        if [[ -n "$_etcStatic" && -e "$_etcStatic"/config-graft ]]; then
          _prevRoot=$_etcStatic
        elif [[ -e /run/current-system ]]; then
          _prevRoot=/run/current-system
        elif [[ -n "$_activatedRoot" && -e /nix/var/nix/profiles/system ]]; then
          _prevRoot=/nix/var/nix/profiles/system
        else
          _prevRoot=$_activatedRoot
        fi
      '';
    }

    {
      # `etc` waits for this record of where /etc/static points before `etc`
      # repoints it at this generation; the reconcile reads it as its BASE root.
      system.activationScripts.config-graft-etc-static.text = ''
        _configGraftEtcStatic=""
        if [[ -e /etc/static ]]; then
          _configGraftEtcStatic=$(readlink -f /etc/static)
        fi
      '';

      system.activationScripts.etc.deps = [ "config-graft-etc-static" ];

      # Always, with no entry too. After the reconcile, seeds of entries no longer
      # in the start path are cleaned out (`clean`), so a seed never outlives the
      # move it was made for; an entry that has just left the start path takes
      # its seed as BASE first. A reboot clears the rest, and so does the first
      # activation that finds `basePath`.
      #
      # `nixos-rebuild dry-activate` runs it too (`supportsDryActivation`), and
      # it then changes nothing: every program takes `--dry-run`
      # (`managed.dryRunCondition`) and says what it would do, and the clean is
      # only reported. Under dry-activate neither `etc` nor the `/etc/static`
      # record runs, so BASE comes from `/run/current-system`, the running
      # generation, which is what a switch's record would name.
      system.activationScripts.config-graft = {
        deps = [ "etc" ];
        supportsDryActivation = true;
        text =
          let
            clean = "${lib.getExe scripts.config-graft-start-path-seed} ${
              lib.escapeShellArgs (
                [
                  "clean"
                  "--root"
                  seedRoot
                ]
                ++ lib.concatMap (e: [
                  "--keep"
                  e.drv.seed
                ]) unitEntries
              )
            }";
          in
          ''
            ${systemModule.activationScript} "$systemConfig" "''${_configGraftEtcStatic-}"
            if ${dryActivate}; then
              echo ${lib.escapeShellArg "config-graft: would run ${clean}"}
            else
              ${clean}
            fi
          '';
      };

      environment.managed.dryRunCondition = dryActivate;

      # The restart trigger, and a start-path entry's merge.
      systemd.packages = unitReconcilers;

      # A warning, not an assertion: a unit from `systemd.packages` with only
      # NixOS overrides has no `ExecStart` here either, and works.
      warnings = map (unit: ''
        `systemdService = "${unit}"` names a service with no ExecStart in this
        configuration, so its drop-in may apply to no unit. A misspelt name
        merges its "activation" entries at every switch, under the running app,
        and its "startPath" entries never. Ignore this if `${unit}` comes from
        `systemd.packages`.
      '') (builtins.filter (unit: !(((serviceOf unit).serviceConfig or { }) ? ExecStart)) declaredUnits);
    }

    (lib.mkIf (activeEntries != [ ]) {
      assertions =
        lib.concatMap (e: [
          {
            assertion = (e.drv.unprunedDesired or null) == null;
            message = ''
              ${e.option}."${e.name}".unprunedSettings is set without
              `systemdService`. Set `systemdService`, or move the keys to
              `settings`.
            '';
          }
          {
            assertion = (e.entry.mode or "activation") == "activation";
            message = ''
              ${e.option}."${e.name}".mode is "startPath" without
              `systemdService`. Set `systemdService` to the service whose start
              path merges it.
            '';
          }
        ]) (builtins.filter (e: unitOf e == null) activeEntries)
        ++ lib.concatMap (
          e:
          let
            overlap = overlappingKeys e.entry.settings e.entry.unprunedSettings;
          in
          [
            {
              assertion = !(lib.hasSuffix ".service" e.drv.unit);
              message = ''
                ${e.option}."${e.name}".systemdService is
                `${e.drv.unit}`; name the service without `.service`.
              '';
            }
            {
              assertion = e.drv.whileRunning.skip == [ ];
              message = ''
                ${e.option}."${e.name}" sets both `systemdService` and
                `whileRunning.skip`; such an entry is merged while its app is
                stopped. Drop `whileRunning.skip`.
              '';
            }
            {
              assertion = overlap == [ ];
              message = ''
                ${e.option}."${e.name}" sets ${lib.concatStringsSep ", " overlap} in both
                `settings` and `unprunedSettings`. A key in `settings` is recorded
                in BASE and pruned when dropped, one in `unprunedSettings` never
                is; set each key in one of them.
              '';
            }
          ]
        ) (builtins.filter (e: unitOf e != null) activeEntries)
        # An activation entry is merged while switch-to-configuration has the
        # unit stopped, which takes all three flags and a unit it may stop; a
        # reload or a restart after activation would let the app's save on stop
        # overwrite the merge. These read the unit's options, which is safe only
        # in an assertion: nothing in `systemd.services` depends on `assertions`.
        ++ lib.concatMap (
          e:
          let
            unit = e.drv.unit;
            service = serviceOf unit;
            unitDirectory = lib.findFirst (dir: lib.hasPrefix "${dir}/" e.drv.target) null (
              unitDirectories (service.serviceConfig or { })
            );
          in
          [
            {
              assertion =
                (service.stopIfChanged or true)
                && (service.restartIfChanged or true)
                && !(service.reloadIfChanged or false);
              message = ''
                ${e.option}."${e.name}" is merged during activation, while
                switch-to-configuration has `${unit}` stopped, which needs
                systemd.services."${unit}" to keep stopIfChanged and
                restartIfChanged true and reloadIfChanged false. Otherwise the
                unit is restarted after activation, or reloaded, and the app's
                own save overwrites the merge. Keep them, or set
                `mode = "startPath"`.
              '';
            }
            {
              assertion =
                !(unitOptionEnabled (service.unitConfig.RefuseManualStop or false))
                && !(unitOptionEnabled (service.unitConfig.X-OnlyManualStart or false));
              message = ''
                ${e.option}."${e.name}" is merged during activation, while
                switch-to-configuration has `${unit}` stopped, but `${unit}`
                sets RefuseManualStop or X-OnlyManualStart, so a switch never
                stops it and the entry would never be merged. Set
                `mode = "startPath"`.
              '';
            }
            {
              assertion = !(unitOptionEnabled (service.serviceConfig.DynamicUser or false));
              message = ''
                ${e.option}."${e.name}" is merged during activation, as root,
                but `${unit}` has a DynamicUser, whose user and state systemd
                sets up only at the unit's start. Set `mode = "startPath"`.
              '';
            }
            {
              assertion = unitDirectory == null;
              message = ''
                ${e.option}."${e.name}" is merged during activation, as root,
                but its target is under `${toString unitDirectory}`, which
                systemd sets up for `${unit}` only at its start. Set
                `mode = "startPath"`.
              '';
            }
          ]
        ) (builtins.filter (e: unitOf e != null) activationEntries)
        ++ map (e: {
          assertion = lib.hasPrefix "/" e.drv.basePath;
          message = ''
            ${e.option}."${e.name}".basePath is `${e.drv.basePath}`, which is
            not an absolute path.
          '';
        }) basePathEntries
        # Confinement binds into its chroot only what the unit's own options
        # name, never the drop-in's `ExecStartPre`.
        ++ map (e: {
          assertion = !((serviceOf e.drv.unit).confinement.enable or false);
          message = ''
            ${e.option}."${e.name}" is merged in the start path of
            `${e.drv.unit}`, which sets confinement.enable: its chroot holds only
            what the unit's own options name, so the merge could not run. Set
            `mode = "activation"`, or turn confinement off.
          '';
        }) unitEntries
        ++ lib.mapAttrsToList (basePath: sharing: {
          assertion = builtins.length sharing < 2;
          message = ''
            ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing}
            share the basePath `${basePath}`, so each would prune against the
            other's DESIRED. Give each its own.
          '';
        }) (builtins.groupBy (e: e.drv.basePath) basePathEntries)
        ++ map (e: {
          assertion = !(builtins.elem e.drv.basePath (map (other: other.drv.target) activeEntries));
          message = ''
            ${e.option}."${e.name}".basePath is `${e.drv.basePath}`, the target of
            a managed entry. Give it a path of its own.
          '';
        }) basePathEntries;
    })
  ];
}
