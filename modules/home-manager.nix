# home-manager module: declaratively manage config files an application owns and
# writes to itself, via `home.managed{Json,Plist,Yaml,Toml}`. Declares the options
# and wires each format's activation directly (the format records, the
# reconciler and the shared assertions come from ./lib), so this module reads top
# to bottom. The flake applies it with `self` so the default package is this flake's
# own build, so no overlay or `PATH` entry is needed.
#
# BASE rationale: config-graft needs the settings we applied *last* time as BASE.
# We take them from the previous home-manager generation, not mutable state. Every
# active entry's DESIRED is linked into one tree, kept as a single `home.file` under
# a fixed name (`baseTreeRel`), so the prior generation's copy is reachable at
# `$oldGenPath/home-files/<baseTreeRel>/<baseLinkPath>` on the next switch
# (GC-safe: the old generation is a GC root). Unset $oldGenPath on the first
# switch -> no pruning.
#
# The name is fixed so that listing `home.file` never needs an entry's `source` or
# `settings`: an entry may then read `config.home.file`, which with one link per
# active entry recursed into itself.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  configGraftLib = import ./lib { inherit lib pkgs; };
  formats = lib.attrValues configGraftLib.formats;

  defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;

  homeTargetExample = {
    json = ".config/app/config.json";
    yaml = ".config/app/config.yaml";
    toml = ".config/app/config.toml";
    plist = "Library/Preferences/com.example.app.plist";
  };

  # An entry's `target`, relative to $HOME as `home.file` takes it: an absolute path
  # under the home directory loses that prefix, so it names the same file as its
  # relative form, in the overlap guard too. One outside $HOME stays absolute, and
  # an assertion refuses it.
  targetOption =
    { example, description }:
    lib.mkOption {
      type = lib.types.str;
      inherit example;
      apply = lib.removePrefix "${config.home.homeDirectory}/";
      description = ''
        ${description}, relative to the home directory. An absolute path under the
        home directory is taken relative to it, as in `home.file`; one outside it
        fails evaluation.
      '';
    };

  managedOption =
    format:
    lib.mkOption {
      default = { };
      description = ''
        ${format.name} configuration files that an application owns and writes to, but
        which home-manager should partially manage. Each entry deep-merges its
        {option}`settings` into {option}`target` during activation (via
        {command}`config-graft`), keeping keys the app wrote that aren't managed here
        and pruning keys dropped from Nix. Removing an entry forgets it and leaves its
        keys in place; set its {option}`settings` to `null` for a switch first to
        remove them. All activation is handled by this module.
      '';
      # Each entry's options come from the modules `imports` adds.
      type = lib.types.attrsOf (lib.types.submodule { });
    };

  # The `directory` subcommand option: reconcile a whole `source` tree into a target
  # directory. Distinct from the byte formats (no `settings`), so it lives beside
  # the format loop rather than in it.
  directoryOption = lib.mkOption {
    default = { };
    description = ''
      Directory *trees* an application owns and writes to, which home-manager should
      partially manage. Each entry reconciles its {option}`source` tree into
      {option}`target` during activation (via {command}`config-graft
      directory`): files the app created are kept, files dropped from {option}`source`
      are pruned, and per-file mode/xattrs (and, unless {option}`noOwner`, owner) are
      reconciled. Removing an entry forgets it and leaves its files in place; set its
      {option}`source` to `null` for a switch first to remove them. All activation is
      handled by this module.
    '';
    type = lib.types.attrsOf (lib.types.submodule { });
  };

  # Where the previous generation's `home.file` links live during activation, as
  # a shell expression; meaningful only when `oldGenPath` is set.
  prevGenRoot = "$oldGenPath/home-files";

  baseTreeRel = ".local/state/config-graft/base";

  # Sets `_prev` to the previous generation's BASE for an entry. Absent on the first
  # switch, for a newly added entry, and from a generation without the tree, so
  # `_prev` stays empty.
  previousBaseSnippet = baseLinkPath: ''
    _prev=""
    if [[ -v oldGenPath && -e "${prevGenRoot}"/${lib.escapeShellArg "${baseTreeRel}/${baseLinkPath}"} ]]; then
      _prev="${prevGenRoot}"/${lib.escapeShellArg "${baseTreeRel}/${baseLinkPath}"}
      verboseEcho "Pruning against previous BASE $_prev"
    fi
  '';

  # Every entry's reconciler builder (`reconciler/platforms/`) over its
  # format's: the host's, as nix-darwin's and NixOS's (Darwin's, or Linux's with
  # its 15-byte pgrep name cut), then home-manager's, whose dry run the snippet
  # hands `bin/reconcile` as a second argument `--dry-run`.
  homeManagerBuilder =
    let
      inherit (configGraftLib.reconciler) withHomeManager withDarwin withLinux;
    in
    builder:
    withHomeManager (
      if pkgs.stdenv.hostPlatform.isDarwin then withDarwin builder else withLinux builder
    );

  # An entry's reconciler, from its format record (`lib/formats/`): its format's,
  # plist's `cfprefsdDomain` record, or for a directory the directory's.
  # A file or tree is under the home directory; a domain is the bare id, the
  # user's own domain.
  reconcilerOf =
    { option, format }:
    name: entry:
    let
      domain = (entry.cfprefsdDomain or null) != null;
    in
    let
      entryFormat = if domain then format.domain else format;
    in
    configGraftLib.entryReconciler {
      inherit option name entry;
      format = entryFormat;
      target = if domain then entry.cfprefsdDomain else "${config.home.homeDirectory}/${entry.target}";
      platform = {
        builder = homeManagerBuilder entryFormat.builder;
        args = { };
      };
    };

  # Each option's entries and the reconcilers of the active ones, by name: one
  # group per format, then the directories (every one active: `source` is
  # required).
  fileGroups = map (
    format:
    let
      option = "home.${format.optionName}";
      entries = config.home.${format.optionName};
    in
    {
      inherit format option entries;
      reconcilers = lib.filterAttrs (_: drv: drv.active) (
        lib.mapAttrs (reconcilerOf { inherit option format; }) entries
      );
    }
  ) formats;

  directories = rec {
    option = "home.managedDirectory";
    entries = config.home.managedDirectory;
    reconcilers = lib.mapAttrs (reconcilerOf {
      inherit option;
      format = configGraftLib.directoryFormat;
    }) entries;
  };

  # One option's active entries as `{ option, name, entry, drv, baseLinkPath, script }`:
  # `drv` the entry's reconciler, `baseLinkPath` its path in the BASE tree, and
  # `script` its activation snippet.
  entriesOf =
    group:
    lib.mapAttrsToList (
      name: drv:
      let
        inherit (drv) baseLinkPath;
      in
      {
        inherit (group) option;
        inherit name drv baseLinkPath;
        entry = group.entries.${name};
        script =
          previousBaseSnippet baseLinkPath
          + configGraftLib.activationLine {
            reconciler = drv;
            honourDryRun = true;
          };
      }
    ) group.reconcilers;

  directoryEntries = entriesOf directories;

  # Every active entry's DESIRED (a directory entry's tree) linked at its
  # `baseLinkPath`, in one tree rather than listed in `home.file`.
  baseTree = pkgs.linkFarm "config-graft-base" (map (e: e.drv.baseLink) activeEntries);

  # After `linkGeneration`, which removes the previous generation's stale
  # `home.file` links: an entry moved from `home.file` would otherwise meet its old
  # read-only store link, which config-graft cannot write.
  activationAfter = [
    "writeBoundary"
    "linkGeneration"
  ];

  # Every active entry, every directory included.
  activeEntries = lib.concatMap entriesOf fileGroups ++ directoryEntries;

  # Split by what each reconciles: its `target`, or a `cfprefsdDomain` (which its
  # extension records), whose reconciler's target is the domain.
  targetEntries = builtins.filter (e: !(e.drv.isDomain or false)) activeEntries;
  domainEntries = builtins.filter (e: e.drv.isDomain or false) activeEntries;
in
{
  imports =
    map (
      format:
      configGraftLib.entryOptions {
        parent = "home";
        inherit format;
        defaultPackage = config.home.managed.package;
        targetOption = targetOption {
          example = homeTargetExample.${format.name};
          description = "Path of the managed ${format.name} file";
        };
      }
    ) formats
    ++ map (
      format:
      format.optionsModule {
        parent = "home";
        cfprefsdDescription = ''
          Darwin preference domain backing this plist (e.g. `com.example.app` for
          {file}`~/Library/Preferences/com.example.app.plist`). When set,
          {option}`settings` are reconciled through `cfprefsd` instead of by
          editing {option}`target` in place: {command}`defaults export` reads the
          live domain, {command}`config-graft` deep-merges and prunes, and
          {command}`defaults import` writes the result back, so the change isn't
          lost to cfprefsd's in-memory cache. A running app keeps its own copy of
          the prefs, so quit it before switching and relaunch afterwards: name
          its bundle id in {option}`whileRunning.restart` to have that done, or
          its process in {option}`whileRunning.skip` to leave the domain alone
          while it runs. {option}`target` is ignored in this mode.
        '';
      }
    ) formats
    ++ [
      (configGraftLib.directoryOptions {
        parent = "home";
        defaultPackage = config.home.managed.package;
        targetOption = targetOption {
          example = ".config/app";
          description = "Path of the managed directory";
        };
        sourceDescription = ''
          The directory tree reconciled into {option}`target` (a path, or a derivation
          that builds one). Its files' modes become the desired modes, so build it with
          the modes you want; a plain store copy is root-owned and read-only, which is
          why {option}`noOwner` defaults to `true` on this (non-root) activation.
        '';
      })
      (configGraftLib.directoryFormat.optionsModule {
        parent = "home";
        noOwnerDefault = true;
      })
    ];

  options.home =
    builtins.listToAttrs (
      map (format: {
        name = format.optionName;
        value = managedOption format;
      }) formats
    )
    // {
      managedDirectory = directoryOption;

      managed.package = lib.mkOption {
        type = lib.types.package;
        default = defaultPackage;
        defaultText = lib.literalExpression "config-graft.packages.\${system}.default";
        description = ''
          Default config-graft package for every `home.managed*` entry. Defaults to this
          flake's own build; override a single entry with its `package` option.
        '';
      };

      managed.reconcilers = lib.mkOption {
        type = lib.types.attrsOf (lib.types.attrsOf lib.types.package);
        readOnly = true;
        internal = true;
        description = ''
          Each active entry's reconciler, by option name and entry name: the
          derivation whose `bin/reconcile` reconciles it.
        '';
      };
    };

  config = {
    home.managed.reconcilers =
      builtins.listToAttrs (
        map (group: lib.nameValuePair group.format.optionName group.reconcilers) fileGroups
      )
      // {
        managedDirectory = directories.reconcilers;
      };

    # The BASE tree, readable next switch (a directory DESIRED in it is a symlink
    # to the store tree, which config-graft follows as the BASE root).
    home.file.${baseTreeRel}.source = baseTree;

    # One activation entry per format (a static key), defined only when it has entries.
    home.activation = builtins.listToAttrs (
      map (group: {
        name = group.format.optionName;
        value = lib.mkIf (group.reconcilers != { }) (
          lib.hm.dag.entryAfter activationAfter (lib.concatMapStringsSep "\n" (e: e.script) (entriesOf group))
        );
      }) fileGroups
      ++ [
        {
          name = "managedDirectory";
          value = lib.mkIf (directories.entries != { }) (
            lib.hm.dag.entryAfter activationAfter (lib.concatMapStringsSep "\n" (e: e.script) directoryEntries)
          );
        }
      ]
    );

    warnings = lib.concatMap (e: e.drv.warnings) activeEntries;

    assertions =
      lib.concatMap (e: e.drv.assertions) activeEntries
      ++ configGraftLib.mkSharedBaseAssertions {
        entries = map (e: {
          inherit (e) option name;
          base = e.drv.baseLinkPath;
        }) activeEntries;
      }
      ++ map (e: {
        assertion = !(lib.hasPrefix "/" e.entry.target);
        message = ''
          ${e.option}."${e.name}".target is `${e.entry.target}`, outside the home
          directory `${config.home.homeDirectory}`. A home-manager entry's target is
          relative to it; manage a file elsewhere from the NixOS or nix-darwin module.
        '';
      }) targetEntries
      ++ configGraftLib.mkSharedTargetAssertions {
        what = "target";
        entries = map (e: {
          inherit (e) option name;
          inherit (e.entry) target;
        }) targetEntries;
      }
      ++ configGraftLib.mkSharedTargetAssertions {
        what = "cfprefsd domain";
        entries = map (e: {
          inherit (e) option name;
          inherit (e.drv) target;
        }) domainEntries;
      }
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
        ) (map (e: e.entry.target) activeEntries)
      );
  };
}
