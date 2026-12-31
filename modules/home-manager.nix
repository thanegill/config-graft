# home-manager module: declaratively manage config files an application owns and
# writes to itself, via `home.managed{Json,Plist,Yaml,Toml,Xml}`. Declares the
# options and the checks every platform has through ./lib/entries.nix, and then its own
# checks and its activation, so this module reads top to bottom. The flake applies it
# with `self` so the default package is this flake's own build, so no overlay or
# `PATH` entry is needed.
#
# BASE, the DESIRED an entry last applied, is a link per entry under the user's
# state directory (`baseRoot`), which its reconciler replaces once it has applied
# another, and registers with Nix as a garbage collector root, since only root
# can write Nix's own `gcroots`. It belongs to no generation, so a skipped or
# failed entry keeps its old one.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  configGraftLib = import ./lib { inherit lib pkgs; };

  # Where BASE is kept, as a word of shell: found as home-manager's own activation
  # finds its state directory.
  baseRoot = ''"''${XDG_STATE_HOME:-$HOME/.local/state}/config-graft/base"'';

  entries = import ./lib/entries.nix {
    inherit config lib pkgs;
    parent = "home";
    defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;

    description =
      format:
      if format.name == "directory" then
        ''
          Directory *trees* an application owns and writes to, which home-manager should
          partially manage. Each entry reconciles its {option}`source` tree into
          {option}`target` during activation (via {command}`config-graft
          directory`): files the app created are kept, files dropped from {option}`source`
          are pruned, and per-file mode/xattrs (and, unless {option}`noOwner`, owner) are
          reconciled. Removing an entry forgets it and leaves its files in place; set its
          {option}`source` to `null` for a switch first to remove them. All activation is
          handled by this module.
        ''
      else
        ''
          ${format.name} configuration files that an application owns and writes to, but
          which home-manager should partially manage. Each entry deep-merges its
          {option}`settings` into {option}`target` during activation (via
          {command}`config-graft`), keeping keys the app wrote that aren't managed here
          and pruning keys dropped from Nix. Removing an entry forgets it and leaves its
          keys in place; set its {option}`settings` to `null` for a switch first to
          remove them. All activation is handled by this module.
        '';

    # Relative to $HOME as `home.file` takes it: an absolute path under the home
    # directory loses that prefix, so it names the same file as its relative form, in
    # the overlap guard too. One outside $HOME stays absolute, and an assertion
    # refuses it.
    targetOption =
      format:
      lib.mkOption {
        type = lib.types.str;
        example =
          {
            directory = ".config/app";
            plist = "Library/Preferences/com.example.app.plist";
          }
          .${format.name} or ".config/app/config.${format.name}";
        apply = lib.removePrefix "${config.home.homeDirectory}/";
        description = ''
          Path of the managed ${
            if format.name == "directory" then "directory" else "${format.name} file"
          }, relative to the home directory. An absolute path under the
          home directory is taken relative to it, as in `home.file`; one outside it
          fails evaluation. An entry pointed at another target starts fresh there:
          nothing the app holds in it is pruned.
        '';
      };

    sourceDescription = ''
      The directory tree reconciled into {option}`target` (a path, or a derivation
      that builds one). Its files' modes become the desired modes, so build it with
      the modes you want; a plain store copy is root-owned and read-only, which is
      why {option}`noOwner` defaults to `true` on this (non-root) activation.
    '';

    cfprefsdDescription = ''
      Darwin preference domain backing this plist (e.g. `com.example.app` for
      {file}`~/Library/Preferences/com.example.app.plist`). When set,
      {option}`settings` are reconciled through `cfprefsd` instead of by
      editing {option}`target` in place: {command}`defaults export` reads the
      live domain, {command}`config-graft` deep-merges and prunes, and
      {command}`defaults import` writes the result back, so the change isn't
      lost to cfprefsd's in-memory cache. A running app keeps its own copy of
      the prefs, so quit it before switching and relaunch afterwards: name
      its bundle id in {option}`restartIfChanged` to have that done, or in
      {option}`skipIfRunning` to leave the domain alone while it runs. {option}`target` is ignored in this mode.
    '';

    targetPath = entry: "${config.home.homeDirectory}/${entry.target}";
    # The bare id is the user's own domain.
    domainTarget = lib.id;

    # The host's builder, as nix-darwin's and NixOS's (Darwin's, or Linux's with its
    # process names), then home-manager's.
    platformBuilder =
      { format, ... }:
      let
        inherit (configGraftLib.reconciler) withHomeManager withDarwin withLinux;
        withHost = if pkgs.stdenv.hostPlatform.isDarwin then withDarwin else withLinux;
      in
      {
        builder = withHomeManager (withHost format.builder);
        args = { };
      };
  };
in
{
  imports = [ entries.module ];

  # One step for every entry, and with none left too, to forget the removed ones.
  # After `linkGeneration`, which removes the previous generation's stale `home.file`
  # links: an entry moved from `home.file` would otherwise meet its old read-only
  # store link, which config-graft cannot write. After the packages and apps too,
  # which home-manager would else order by name: a failed entry must not leave them on
  # the old generation, nor an app be relaunched before its update.
  home.activation.configGraft =
    lib.hm.dag.entryAfter
      [
        "writeBoundary"
        "linkGeneration"
        "installPackages"
        "copyApps"
      ]
      ''
        ${lib.getExe configGraftLib.activate} ${config.home.managed.entries} ${baseRoot} ''${DRY_RUN+--dry-run}
      '';

  assertions =
    map (e: {
      assertion = !(lib.hasPrefix "/" e.entry.target);
      message = ''
        ${e.option}."${e.name}".target is `${e.entry.target}`, outside the home
        directory `${config.home.homeDirectory}`. A home-manager entry's target is
        relative to it; manage a file elsewhere from the NixOS or nix-darwin module.
      '';
    }) entries.targetEntries
    # config-graft reconciles a mutable file/tree in place; `home.file` symlinks an
    # immutable store path. The same path can't be both, so reject the overlap
    # (byte formats and directories alike). A `home.file` entry links to its
    # `target`, not its name, and only while enabled.
    ++ (
      let
        homeFilesByTarget = lib.groupBy (name: config.home.file.${name}.target) (
          lib.attrNames (lib.filterAttrs (_: file: file.enable) config.home.file)
        );
      in
      map (
        path:
        let
          homeFiles = homeFilesByTarget.${path} or [ ];
          homeFileAttrs = lib.concatMapStringsSep ", " (
            name: "`home.file.${lib.strings.escapeNixIdentifier name}`"
          ) homeFiles;
        in
        {
          assertion = homeFiles == [ ];
          message = ''
            ${homeFileAttrs} and a config-graft `managed<Format>`/`managedDirectory`
            entry both manage `${path}`. `home.file` creates an immutable store symlink,
            while config-graft reconciles a mutable path in place; declare it in one.
          '';
        }
      ) (map (e: e.entry.target) entries.activeEntries)
    );
}
