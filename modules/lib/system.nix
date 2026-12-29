# What the NixOS and nix-darwin modules share, over what every platform does
# (`entries.nix`): what `environment.managed*` says, where BASE is kept, and the
# checks of a system entry. Each calls this with its reconcilers' `platformBuilder`,
# imports the `module` it returns, and wires activation its own way.
#
# Where BASE is kept: a link per entry under `environment.managed.baseRoot`, in
# Nix's `gcroots` directory, which each reconciler points at the DESIRED it
# applied (`config-graft-base`). A direct root needs no Nix to make, so NixOS's
# boot activation, in the systemd initrd too, and a system without a Nix daemon
# record as a switch does.
#
# Plist entries may set `cfprefsdDomain` to reconcile through `cfprefsd` instead of
# editing the file, addressed by path as the system-wide domain under
# /Library/Preferences (`systemDomain`); a build-time assertion requires Darwin.
{
  config,
  lib,
  pkgs,
  defaultPackage,
  # As `entries.nix` takes it.
  platformBuilder,
}:
let
  configGraftLib = import ./. { inherit lib pkgs; };

  entries = import ./entries.nix {
    inherit
      config
      lib
      pkgs
      defaultPackage
      platformBuilder
      ;
    parent = "environment";

    description =
      format:
      if format.name == "directory" then
        ''
          System-level directory *trees* an application owns and writes to, which should
          be partially managed declaratively. Each entry reconciles its {option}`source`
          tree into the absolute {option}`target` during system activation (via
          {command}`config-graft directory`): files the app created are kept,
          files dropped from {option}`source` are pruned, and per-file mode/owner/xattrs
          are reconciled. Removing an entry forgets it and leaves its files in place;
          set its {option}`source` to `null` for an activation first to remove them.
        ''
      else
        ''
          System-level ${format.name} configuration files that an application owns and
          writes to, but which should be partially managed declaratively. Each entry
          deep-merges its {option}`settings` into the absolute {option}`target` during
          system activation (via {command}`config-graft`), keeping keys the app wrote
          that aren't managed here and pruning keys dropped from Nix. Removing an
          entry forgets it and leaves its keys in place; set its {option}`settings` to
          `null` for an activation first to remove them.
        '';

    targetOption =
      format:
      lib.mkOption {
        type = lib.types.str;
        example =
          {
            directory = "/etc/app";
            plist = "/Library/Preferences/com.example.app.plist";
          }
          .${format.name} or "/etc/app/config.${format.name}";
        description =
          if format.name == "directory" then
            ''
              Absolute path of the managed directory. Defaults to the attribute name.
              An entry pointed at another target starts fresh there: nothing in it is
              pruned.
            ''
          else
            ''
              Absolute path of the managed ${format.name} file. Defaults to the
              attribute name. An entry pointed at another target starts fresh there:
              nothing the app holds in it is pruned.
            '';
      };

    sourceDescription = ''
      The directory tree reconciled into {option}`target` (a path, or a derivation
      that builds one). Its files' modes/owner become the desired attributes; system
      activation runs as root, so a store-owned (root) tree applies as-is.
    '';

    cfprefsdDescription = ''
      Darwin preference domain backing this system plist (e.g. `com.example.app`
      for {file}`/Library/Preferences/com.example.app.plist`). When set,
      {option}`settings` are reconciled through `cfprefsd` during system
      activation instead of by editing {option}`target` in place:
      {command}`defaults export` reads the live domain, {command}`config-graft`
      deep-merges and prunes, and {command}`defaults import` writes it back, so
      the change isn't lost to cfprefsd's in-memory cache. A domain id is
      reconciled as the system-wide (any-user) domain: `com.example.app` as
      {file}`/Library/Preferences/com.example.app`, and `NSGlobalDomain` as
      {file}`/Library/Preferences/.GlobalPreferences`. Anything holding a `/`
      must be an absolute path, and is used as given. A user's own value for
      a key still overrides it for that user. Name an app that writes the
      domain in {option}`restartIfChanged` to quit and relaunch it around
      the reconcile (as {option}`system.primaryUser`), or in
      {option}`skipIfRunning` to leave the domain alone while it runs.
      {option}`target` is ignored in this mode.
    '';

    targetPath = entry: entry.target;
    # By path: as root, a bare id would be root's own user domain.
    domainTarget = configGraftLib.systemDomain;
  };

  inherit (entries) activeEntries targetEntries domainEntries;
in
{
  # The entries, which NixOS reads beside the module.
  inherit (entries) declaredEntries activeEntries;

  module = {
    imports = [ entries.module ];

    options.environment.managed.baseRoot = lib.mkOption {
      type = lib.types.str;
      default = "/nix/var/nix/gcroots/config-graft";
      internal = true;
      description = ''
        The directory that holds each entry's BASE link, under Nix's
        `gcroots` so garbage collection keeps what it points at. An option
        only so that this flake's tests can keep theirs elsewhere.
      '';
    };

    config.assertions =
      # A system entry acts as `system.primaryUser`, which must be set.
      map (e: {
        assertion =
          e.entry.skipIfRunning ++ e.entry.restartIfChanged == [ ]
          || !pkgs.stdenv.hostPlatform.isDarwin
          || (e.drv.asUser or null) != null;
        message = ''
          ${e.option}."${e.name}".${
            if e.entry.restartIfChanged == [ ] then "skipIfRunning" else "restartIfChanged"
          } is set, but
          system.primaryUser is not: a system entry asks about, quits and
          relaunches an app as that user. Set system.primaryUser.
        '';
      }) activeEntries
      ++ map (e: {
        assertion = lib.hasPrefix "/" e.drv.target;
        message = ''
          ${e.option}."${e.name}".target is `${e.drv.target}`, which is not an
          absolute path. A system entry's target is used as given; start it with `/`.
        '';
      }) targetEntries
      ++ map (e: {
        assertion = !(lib.hasInfix "/" e.entry.cfprefsdDomain) || lib.hasPrefix "/" e.entry.cfprefsdDomain;
        message = ''
          ${e.option}."${e.name}".cfprefsdDomain is `${e.entry.cfprefsdDomain}`, a path
          that is not absolute. A system domain holding a `/` is used as a path, as
          given; start it with `/`, or give a bare id such as `com.example.app`.
        '';
      }) domainEntries
      ++ (
        # config-graft reconciles a mutable file/tree in place; `environment.etc`
        # symlinks an immutable store path into /etc. Reject a target that is
        # also an etc entry (byte formats and directories alike).
        let
          etcTargets = map (e: "/etc/${e.target}") (lib.attrValues config.environment.etc);
          managedTargets = map (e: e.drv.target) activeEntries;
        in
        map (target: {
          assertion = !(lib.elem target etcTargets);
          message = ''
            `environment.etc` and a config-graft `managed<Format>`/`managedDirectory`
            entry both manage `${target}`. `environment.etc` creates an immutable store
            symlink, while config-graft reconciles a mutable path in place; declare it
            in one.
          '';
        }) managedTargets
      )
      ++ map (e: {
        # As `sourceType` requires: a path literal, or a path in the store.
        assertion =
          e.entry.source == null
          || builtins.isPath e.entry.source
          || lib.types.pathInStore.check e.entry.source;
        message = ''
          ${e.option}."${e.name}".source is `${toString e.entry.source}`, a path outside
          the Nix store. An entry reconciled in activation keeps BASE as a link
          into the store, and this one would link the live file, so nothing
          dropped from it would ever be pruned. Use a path literal or a store
          path (on NixOS, or set `systemdService` to merge it at that service's
          start).
        '';
      }) (builtins.filter (e: !(e.drv ? systemdUnitDropIn)) activeEntries);
  };
}
