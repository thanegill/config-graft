# home-manager module: declaratively manage config files an application owns and
# writes to itself, via `home.managed{Json,Plist,Yaml,Toml}`. Declares the options
# and wires each format's activation directly (the format descriptors and the
# shared entry/DESIRED/assertion helpers come from ./lib), so this module reads top
# to bottom. The flake applies it with `self` so the default package is this flake's
# own build, so no overlay or `PATH` entry is needed.
#
# BASE rationale: config-graft needs the settings we applied *last* time as BASE.
# We take them from the previous home-manager generation, not mutable state. Every
# active entry's DESIRED is linked into one tree, kept as a single `home.file` under
# a fixed name (`baseTreeRel`), so the prior generation's copy is reachable at
# `$oldGenPath/home-files/<baseTreeRel>/<baseRel>` on the next switch (GC-safe: the
# old generation is a GC root). Unset $oldGenPath on the first switch -> no pruning.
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
  configGraftLib = import ./lib;
  inherit (configGraftLib) formats;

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
      type = configGraftLib.entryType {
        inherit
          lib
          pkgs
          format
          ;
        parent = "home";
        defaultPackage = config.home.managed.package;
        targetOption = targetOption {
          example = homeTargetExample.${format.name};
          description = "Path of the managed ${format.name} file";
        };
        cfprefsdDescription = ''
          macOS preference domain backing this plist (e.g. `com.example.app` for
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
      };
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
    type = configGraftLib.directoryEntryType {
      inherit lib pkgs;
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
      noOwnerDefault = true;
    };
  };

  # Where the previous generation's `home.file` links live during activation, as
  # a shell expression; meaningful only when `oldGenPath` is set.
  prevGenRoot = "$oldGenPath/home-files";

  baseTreeRel = ".local/state/config-graft/base";

  # Sets `_prev` to the previous generation's BASE for an entry. Absent on the first
  # switch, for a newly added entry, and from a generation without the tree, so
  # `_prev` stays empty.
  prevBase = baseRel: ''
    _prev=""
    if [[ -v oldGenPath && -e "${prevGenRoot}"/${lib.escapeShellArg "${baseTreeRel}/${baseRel}"} ]]; then
      _prev="${prevGenRoot}"/${lib.escapeShellArg "${baseTreeRel}/${baseRel}"}
      verboseEcho "Pruning against previous BASE $_prev"
    fi
  '';

  # Active directory entries (all of them -- `source` is required), each with
  # its path in the BASE tree and reconcile script.
  directoryEntries = lib.mapAttrs (
    name: entry:
    let
      baseRel = "managed-directory/${
        configGraftLib.snapshotName {
          inherit lib name;
          option = "home.managedDirectory";
        }
      }";
      target = "${config.home.homeDirectory}/${entry.target}";
    in
    {
      inherit baseRel;
      desired = configGraftLib.directoryDesired { inherit pkgs entry; };
      script =
        prevBase baseRel
        + configGraftLib.mkDirectoryReconcileScript {
          inherit
            lib
            pkgs
            entry
            target
            ;
        };
    }
  ) config.home.managedDirectory;

  # All activation is handled here (unlike the system modules, which hand a text
  # blob to their platform's activation phase).
  mkScript =
    {
      format,
      baseRel,
      entry,
      desired,
    }:
    let
      target = "${config.home.homeDirectory}/${entry.target}";
    in
    prevBase baseRel
    + configGraftLib.mkEntryReconcileScript {
      inherit
        lib
        pkgs
        format
        entry
        desired
        target
        ;
    };

  # Per-format active entries, each with its path in the BASE tree, DESIRED, and
  # script.
  byFormat = map (
    format:
    let
      active = lib.filterAttrs (_: configGraftLib.isActive) config.home.${format.optionName};

      entries = lib.mapAttrs (
        name: entry:
        let
          baseRel = "managed-${format.name}/${
            configGraftLib.snapshotName {
              inherit lib name;
              option = "home.${format.optionName}";
            }
          }";
          desired = configGraftLib.mkDesired {
            inherit
              lib
              pkgs
              format
              name
              entry
              ;
          };
        in
        {
          inherit baseRel desired;
          script = mkScript {
            inherit
              format
              baseRel
              entry
              desired
              ;
          };
        }
      ) active;
    in
    {
      inherit format active entries;
    }
  ) formats;

  # Every active entry's DESIRED (a directory entry's tree) linked at its
  # `baseRel`, in one tree rather than listed in `home.file`.
  baseTree = pkgs.linkFarm "config-graft-base" (
    map (e: {
      name = e.baseRel;
      path = e.desired;
    }) (lib.concatMap (x: lib.attrValues x.entries) byFormat ++ lib.attrValues directoryEntries)
  );

  # After `linkGeneration`, which removes the previous generation's stale
  # `home.file` links: an entry moved from `home.file` would otherwise meet its old
  # read-only store link, which config-graft cannot write.
  activationAfter = [
    "writeBoundary"
    "linkGeneration"
  ];

  # Managed targets (relative to $HOME) across all formats + directories, for the
  # overlap guard.
  managedTargets =
    lib.concatMap (x: lib.mapAttrsToList (_: entry: entry.target) x.active) byFormat
    ++ lib.mapAttrsToList (_: entry: entry.target) config.home.managedDirectory;

  # Every active entry as `{ option, name, entry }`, split by what it reconciles:
  # its `target`, or a `cfprefsdDomain`, which ignores the target.
  activeEntries =
    lib.concatMap (
      x:
      lib.mapAttrsToList (name: entry: {
        option = "home.${x.format.optionName}";
        inherit name entry;
      }) x.active
    ) byFormat
    ++ lib.mapAttrsToList (name: entry: {
      option = "home.managedDirectory";
      inherit name entry;
    }) config.home.managedDirectory;
  isDomainEntry = e: (e.entry.cfprefsdDomain or null) != null;
  targetEntries = builtins.filter (e: !isDomainEntry e) activeEntries;
  domainEntries = builtins.filter isDomainEntry activeEntries;
in
{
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
    };

  config = {
    # The BASE tree, readable next switch (a directory DESIRED in it is a symlink
    # to the store tree, which config-graft follows as the BASE root).
    home.file.${baseTreeRel}.source = baseTree;

    # One activation entry per format (a static key), defined only when it has entries.
    home.activation = builtins.listToAttrs (
      map (x: {
        name = x.format.optionName;
        value = lib.mkIf (x.active != { }) (
          lib.hm.dag.entryAfter activationAfter (
            lib.concatStringsSep "\n" (lib.mapAttrsToList (_: e: e.script) x.entries)
          )
        );
      }) byFormat
      ++ [
        {
          name = "managedDirectory";
          value = lib.mkIf (directoryEntries != { }) (
            lib.hm.dag.entryAfter activationAfter (
              lib.concatStringsSep "\n" (lib.mapAttrsToList (_: e: e.script) directoryEntries)
            )
          );
        }
      ]
    );

    assertions =
      lib.concatMap (
        x:
        configGraftLib.mkAssertions {
          inherit lib pkgs;
          inherit (x) format active;
          parent = "home";
        }
      ) byFormat
      ++ lib.concatMap (
        x:
        configGraftLib.mkRestartAssertions {
          inherit lib pkgs;
          parent = "home";
          inherit (x.format) optionName;
          entries = x.active;
        }
      ) byFormat
      ++ configGraftLib.mkRestartAssertions {
        inherit lib pkgs;
        parent = "home";
        optionName = "managedDirectory";
        entries = config.home.managedDirectory;
      }
      ++ configGraftLib.mkSnapshotAssertions {
        inherit lib;
        entries =
          lib.concatMap (
            x:
            lib.mapAttrsToList (name: e: {
              option = "home.${x.format.optionName}";
              inherit name;
              snapshot = "${baseTreeRel}/${e.baseRel}";
            }) x.entries
          ) byFormat
          ++ lib.mapAttrsToList (name: e: {
            option = "home.managedDirectory";
            inherit name;
            snapshot = "${baseTreeRel}/${e.baseRel}";
          }) directoryEntries;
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
        inherit lib;
        what = "target";
        entries = map (e: e // { target = e.entry.target; }) targetEntries;
      }
      ++ configGraftLib.mkSharedTargetAssertions {
        inherit lib;
        what = "cfprefsd domain";
        entries = map (e: e // { target = e.entry.cfprefsdDomain; }) domainEntries;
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
        ) managedTargets
      );
  };
}
