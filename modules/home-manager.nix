# home-manager module: declaratively manage config files an application owns and
# writes to itself, via `home.managed{Json,Plist,Yaml,Toml,Xml}`. Declares the
# options and wires each format's activation directly (the format records and the
# shared entry/assertion helpers come from ./lib), so this module reads top to
# bottom. The flake applies it with `self` so the default package is this flake's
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
  configGraftLib = import ./lib { inherit lib pkgs; };
  formats = lib.attrValues configGraftLib.formats;

  defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;

  homeTargetExample = {
    json = ".config/app/config.json";
    yaml = ".config/app/config.yaml";
    toml = ".config/app/config.toml";
    plist = "Library/Preferences/com.example.app.plist";
    xml = ".config/app/config.xml";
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
  prevBase = baseRel: ''
    _prev=""
    if [[ -v oldGenPath && -e "${prevGenRoot}"/${lib.escapeShellArg "${baseTreeRel}/${baseRel}"} ]]; then
      _prev="${prevGenRoot}"/${lib.escapeShellArg "${baseTreeRel}/${baseRel}"}
      verboseEcho "Pruning against previous BASE $_prev"
    fi
  '';

  # Active directory entries (all of them -- `source` is required), each as its
  # plan, with its absolute target, its path in the BASE tree and its reconcile
  # script. The entry's own `target`, relative to $HOME, is what the assertions
  # name.
  directoryPlans = lib.mapAttrs (
    name: entry:
    let
      option = "home.managedDirectory";
      plan = configGraftLib.planDirectoryEntry { inherit option name entry; } // rec {
        target = "${config.home.homeDirectory}/${entry.target}";
        baseRel = "managed-directory/${plan.baseKey}";
        base = "${baseTreeRel}/${baseRel}";
      };
    in
    plan
    // {
      script =
        prevBase plan.baseRel
        + configGraftLib.mkDirectoryReconcileScript {
          inherit lib pkgs plan;
          honourDryRun = true;
        };
    }
  ) config.home.managedDirectory;

  # Per-format active entries, each as its plan, with its absolute target (the
  # entry's own, relative to $HOME, is what the assertions name), its path in the
  # BASE tree and its script. A home-manager domain is the bare id, the user's own
  # domain.
  byFormat = map (
    format:
    let
      option = "home.${format.optionName}";
      declared = lib.mapAttrs (
        name: entry:
        let
          plan = configGraftLib.planFileEntry {
            inherit
              format
              option
              name
              entry
              ;
          };
        in
        plan
        // rec {
          target = "${config.home.homeDirectory}/${entry.target}";
          domain = entry.cfprefsdDomain or null;
          baseRel = "managed-${format.name}/${plan.baseKey}";
          base = "${baseTreeRel}/${baseRel}";
        }
      ) config.home.${format.optionName};
      activeByName = lib.filterAttrs (_: plan: plan.active) declared;
    in
    {
      inherit format;
      plans = lib.mapAttrs (
        _: plan:
        plan
        // {
          script =
            prevBase plan.baseRel
            + configGraftLib.mkEntryReconcileScript {
              inherit lib pkgs plan;
              honourDryRun = true;
            };
        }
      ) activeByName;
    }
  ) formats;

  # Every active entry's DESIRED (a directory entry's tree) linked at its
  # `baseRel`, in one tree rather than listed in `home.file`.
  baseTree = pkgs.linkFarm "config-graft-base" (
    map (e: {
      name = e.baseRel;
      path = e.desired;
    }) activePlans
  );

  # After `linkGeneration`, which removes the previous generation's stale
  # `home.file` links: an entry moved from `home.file` would otherwise meet its old
  # read-only store link, which config-graft cannot write.
  activationAfter = [
    "writeBoundary"
    "linkGeneration"
  ];

  # Every active plan, every directory's included.
  activePlans = lib.concatMap (x: lib.attrValues x.plans) byFormat ++ lib.attrValues directoryPlans;

  # Split by what each reconciles: its `target`, or a `cfprefsdDomain`, which
  # ignores the target.
  targetPlans = builtins.filter (plan: plan.kind != "domain") activePlans;
  domainPlans = builtins.filter (plan: plan.kind == "domain") activePlans;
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
    };

  config = {
    # The BASE tree, readable next switch (a directory DESIRED in it is a symlink
    # to the store tree, which config-graft follows as the BASE root).
    home.file.${baseTreeRel}.source = baseTree;

    # One activation entry per format (a static key), defined only when it has entries.
    home.activation = builtins.listToAttrs (
      map (x: {
        name = x.format.optionName;
        value = lib.mkIf (x.plans != { }) (
          lib.hm.dag.entryAfter activationAfter (
            lib.concatStringsSep "\n" (lib.mapAttrsToList (_: e: e.script) x.plans)
          )
        );
      }) byFormat
      ++ [
        {
          name = "managedDirectory";
          value = lib.mkIf (directoryPlans != { }) (
            lib.hm.dag.entryAfter activationAfter (
              lib.concatStringsSep "\n" (lib.mapAttrsToList (_: e: e.script) directoryPlans)
            )
          );
        }
      ]
    );

    assertions =
      lib.concatMap (plan: plan.assertions) activePlans
      ++ configGraftLib.mkSharedBaseAssertions { entries = activePlans; }
      ++ map (e: {
        assertion = !(lib.hasPrefix "/" e.entry.target);
        message = ''
          ${e.option}."${e.name}".target is `${e.entry.target}`, outside the home
          directory `${config.home.homeDirectory}`. A home-manager entry's target is
          relative to it; manage a file elsewhere from the NixOS or nix-darwin module.
        '';
      }) targetPlans
      ++ configGraftLib.mkSharedTargetAssertions {
        what = "target";
        entries = map (plan: plan // { target = plan.entry.target; }) targetPlans;
      }
      ++ configGraftLib.mkSharedTargetAssertions {
        what = "cfprefsd domain";
        entries = map (plan: plan // { target = plan.domain; }) domainPlans;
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
        ) (map (plan: plan.entry.target) activePlans)
      );
  };
}
