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
#   `mode`, `createIfMissing`, `basePath`), declared by
#   declaring each `environment.managed<Format>` option again with this submodule,
#   which merges with the shared one. Such an entry is merged only while that
#   unit is stopped, in activation or in the unit's start path (`mode`), and
#   restarts the unit when the entry changes, through a drop-in its reconciler
#   holds, in `systemd.packages`;
# - every entry's reconciler builder (`reconciler/platforms/`, picked by
#   `platformBuilder`, its unit options mapped to its arguments): Linux's for
#   every entry, `mkNixosFileReconciler` for a byte-format file,
#   `mkSystemdReconciler` for one tied to a service, and `mkStartPathReconciler`
#   for a `"startPath"` one;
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
              rewrites the whole file. The entry is then merged only while that
              unit is stopped, where {option}`mode` says, and a change to the
              entry restarts the unit, through a systemd drop-in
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

              - `"activation"`: during system activation, as root.
                switch-to-configuration stops a unit whose entry changed before
                activation and starts it after, so the unit must keep
                `stopIfChanged` and `restartIfChanged` true and
                `reloadIfChanged` false (asserted). Updating config-graft alone
                does not restart it. While the unit is running, on a switch that
                did not change the entry, the entry is left alone, with a warning
                if an earlier failure left it unapplied; a boot merges it before
                the unit starts. A unit with `DynamicUser`, or a
                {option}`target` under the unit's `StateDirectory`,
                `RuntimeDirectory`, `CacheDirectory` or `LogsDirectory`, fails
                the build: systemd sets those up for the unit at its start.
              - `"startPath"`: at every start of the unit. An `ExecStartPre`,
                after the unit's own `preStart`, runs config-graft as the unit's
                user, with DESIRED from `LoadCredential`, and a second one, as
                root, records what it applied as BASE. A failed merge fails the
                start. A unit that hides {file}`/nix/var/nix/gcroots` from its
                processes, or runs in a root directory of its own, fails the
                build, since BASE is kept there. A {option}`source` outside the
                store needs this mode.

              With {option}`systemdService` set and `"startPath"`,
              {option}`source` may name an absolute path outside the store,
              such as a rendered sops-nix template. The file reaches the unit as
              a credential, so one only root can read works for any unit user,
              and its BASE, which has no store path to link, is a copy kept at
              {option}`basePath`. A change to such a file restarts nothing by
              itself; have its producer restart the unit (sops-nix's
              `restartUnits`).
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
              switch that changes the entry, or a boot); an entry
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
              Where an entry whose {option}`source` is outside the Nix store
              ({option}`mode` `"startPath"`) keeps its BASE, the contents last
              applied, which the next start prunes against: written (mode 0600,
              as the unit's user) only after a merge succeeds. It holds what
              DESIRED held, secrets included, so keep it beside
              {option}`target`, which holds them too. An entry whose DESIRED is
              in the store reads it as well: one that has stopped using a
              runtime {option}`source` takes it as BASE once, and deletes it
              after that merge succeeds. The default follows {option}`target`, so
              an entry given another target starts fresh there. One set by hand
              must change together with {option}`target`: left as it was, the new
              file is merged against what the old one was given, and what the app
              holds there under the same keys can be removed. The merge also
              marks beside it that it applied. Removing the entry leaves the
              file there, to delete by hand.
            '';
          };
        };
      }
    );

  systemModule = import ./lib/system.nix {
    inherit config lib pkgs;
    defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
    # An entry's builder over its format's: a file's is NixOS's own, by whether
    # it is tied to a `systemdService` and merged in that unit's start path, with
    # its options mapped to the arguments (its credential is named by a hash of
    # its name); a domain's or directory's is Linux's. Each reports a dry run in
    # the "would ..." words of NixOS's own dry activation.
    platformBuilder =
      {
        name,
        entry,
        format,
      }:
      let
        inherit (configGraftLib.reconciler)
          withLinux
          mkNixosFileReconciler
          mkSystemdReconciler
          mkStartPathReconciler
          ;
        dryRunPrefix = "config-graft: would run ";
      in
      if !(entry ? basePath) || (entry.cfprefsdDomain or null) != null then
        {
          builder = withLinux format.builder;
          args = { inherit dryRunPrefix; };
        }
      else if entry.systemdService == null then
        {
          builder = mkNixosFileReconciler;
          args = {
            inherit dryRunPrefix;
            inherit (entry) basePath;
          };
        }
      else
        {
          builder = if entry.mode == "startPath" then mkStartPathReconciler else mkSystemdReconciler;
          args = {
            inherit dryRunPrefix;
            systemd = config.systemd.package;
            inherit (utils) escapeSystemdExecArgs;
            inherit (config.environment.managed) baseRoot;
            unit = entry.systemdService;
            inherit (entry) basePath;
            credentialId = "config-graft-${format.name}-${
              builtins.substring 0 16 (builtins.hashString "sha256" name)
            }";
          };
        };
  };

  inherit (systemModule) activeEntries activationEntries unitEntries;

  unitOf = e: e.drv.unit or null;

  # Every entry whose `basePath` is read: all but a domain's.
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

  # A unit as the configuration defines it, an instance (`app@one`) that has no
  # definition of its own as its template (`app@`).
  serviceOf =
    unit:
    let
      inherit (config.systemd) services;
      template = builtins.match "([^@]+@).+" unit;
    in
    services.${unit} or (if template == null then { } else services.${builtins.head template} or { });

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

  inherit (config.environment.managed) baseRoot;

  # Whether a start-path entry's unit runs in nixpkgs' `confinement` chroot.
  confined = e: (serviceOf e.drv.unit).confinement.enable or false;

  # The words of a unit setting, given as one string or a list of them.
  words =
    value:
    builtins.filter (word: word != "") (
      lib.concatMap (line: lib.splitString " " (toString line)) (lib.toList value)
    );

  # The setting of a unit that keeps `baseRoot` from its start path, or null: a
  # root of its own, an inaccessible path over it, under which systemd mounts
  # nothing, or whatever else is mounted at the deepest path that covers it.
  # There, only a writable bind of the path to itself shows it.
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
        map (e: {
          assertion = (e.entry.mode or "activation") == "activation";
          message = ''
            ${e.option}."${e.name}".mode is "startPath" without
            `systemdService`. Set `systemdService` to the service whose start
            path merges it.
          '';
        }) (builtins.filter (e: e.entry.systemdService == null) activeEntries)
        # A reconciler holds its own drop-in and phases, so one that knows nothing
        # of the entry's service, or of its BASE link, would merge under the
        # running app, or against a BASE the next sweep deletes.
        ++ map (
          e:
          let
            builder = if e.entry.mode == "startPath" then "mkStartPathReconciler" else "mkSystemdReconciler";
          in
          {
            assertion =
              unitOf e == e.entry.systemdService
              && (e.entry.systemdService == null || (e.drv.startPath or false) == (e.entry.mode == "startPath"));
            message = ''
              ${e.option}."${e.name}".reconciler is one for
              ${if unitOf e == null then "no service" else "the service `${unitOf e}`"}${
                lib.optionalString (e.drv.startPath or false) ", merged in its start path"
              }, but the entry has
              `systemdService = ${builtins.toJSON e.entry.systemdService}` and `mode = "${e.entry.mode}"`.
              ${
                if lib.isFunction e.entry.reconciler then
                  "Leave `unit` and `startPath` to those options in the function."
                else if e.entry.systemdService == null then
                  "Set `systemdService` to that service."
                else
                  "Build it with `${builder}` of `config-graft.lib.reconciler`, whose `unit` is that service, or give a function that changes the module's."
              }
            '';
          }
        ) (builtins.filter (e: e.entry.reconciler != null) activeEntries)
        # An activation entry's is handed the entry's own link instead.
        ++
          map
            (
              e:
              let
                inherit (e.drv.systemdUnitDropIn) baseLink;
                entryBaseLink = "${baseRoot}/${e.drv.baseLinkPath}";
              in
              {
                assertion = baseLink == entryBaseLink;
                message = ''
                  ${e.option}."${e.name}".reconciler keeps BASE in
                  `${baseLink}`, but the entry's link is
                  `${entryBaseLink}`, and activation deletes any other. Build it with
                  `baseRoot = config.environment.managed.baseRoot` and
                  `baseLinkPath = ${lib.strings.escapeNixString e.drv.baseLinkPath}`, or leave both out of a function.
                '';
              }
            )
            (
              builtins.filter (
                e: e.entry.reconciler != null && e.drv.systemdUnitDropIn or null != null
              ) unitEntries
            )
        # A service's drop-ins are named by it, and only one of a name is kept. An
        # inactive entry has one too.
        ++ map (
          e:
          let
            entryBaseKey = baseNameOf e.drv.baseLinkPath;
          in
          {
            assertion = e.drv.baseKey == entryBaseKey;
            message = ''
              ${e.option}."${e.name}".reconciler has another `baseKey` than the
              entry's. It names the drop-in for `${e.drv.unit}`, of which only one
              of a name is kept, so another entry's could go missing. Build it with
              `baseKey = ${lib.strings.escapeNixString entryBaseKey}`, or leave it out of a function.
            '';
          }
        ) (builtins.filter (e: e.entry.reconciler != null && unitOf e != null) systemModule.declaredEntries)
        ++ lib.concatMap (e: [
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
        ]) (builtins.filter (e: unitOf e != null) activeEntries)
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
          assertion = !(confined e);
          message = ''
            ${e.option}."${e.name}" is merged in the start path of
            `${e.drv.unit}`, which sets confinement.enable: its chroot holds only
            what the unit's own options name, so the merge could not run. Set
            `mode = "activation"`, or turn confinement off.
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
              ${e.option}."${e.name}" is merged in the start path of
              `${e.drv.unit}`, whose ${toString hiding} hides or replaces
              `${baseRoot}`, where the entry's BASE is kept, so nothing dropped
              from the entry would ever be pruned. Drop that setting, set
              `mode = "activation"`, or, for a mount over it, bind it back with
              `BindPaths = [ "${baseRoot}" ]`.
            '';
          }
        ) (builtins.filter (e: (e.drv.baseRecord or null) != null && !(confined e)) unitEntries)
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
