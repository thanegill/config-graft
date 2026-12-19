# What the NixOS and nix-darwin modules share: each calls this with its
# reconcilers' `platformBuilder`, imports the `module` it returns, and adds
# its own options and config beside it, reading the entries and the
# `activationScript` it returns, which each places into activation its own way. The module declares
# `environment.managed{Json,Plist,Yaml,Toml}` and `managedDirectory` and
# reconciles all managed system files from a single `config-graft-activation`
# script.
#
# Where BASE is kept: each generation embeds its DESIRED into the toplevel
# closure (via `system.systemBuilderCommands`); during activation
# `/run/current-system` still points at the previous generation (the symlink swap
# is activation's last step on both platforms), so the prior BASE is reachable at
# `/run/current-system/<base>`. Absent on the first switch (or for a newly added
# entry) -> no pruning.
#
# NixOS also activates at every boot, before `/run/current-system` exists, and need
# not boot the generation last activated, so nixos.nix also links BASE (`baseTree`)
# into the etc tree, which /etc/static names for the last activated generation
# until this activation's `etc` step repoints it; see `activationScript` and
# nixos.nix. nix-darwin's boot does not run this script.
#
# Plist entries may set `cfprefsdDomain` to reconcile through `cfprefsd` instead of
# editing the file, addressed by path as the system-wide domain under
# /Library/Preferences (`systemDomain`); a build-time assertion requires Darwin.
let
  systemTargetExample = {
    json = "/etc/app/config.json";
    yaml = "/etc/app/config.yaml";
    toml = "/etc/app/config.toml";
    plist = "/Library/Preferences/com.example.app.plist";
  };
in
{
  config,
  lib,
  pkgs,
  defaultPackage,
  # The wrapper's reconciler builder for one entry, `{ name, entry, format }`
  # (`format` its format record): `{ builder, args }`, the platform's builder
  # over the format record's, and the arguments it adds.
  platformBuilder,
}:
let
  configGraftLib = import ./. { inherit lib pkgs; };
  formats = lib.attrValues configGraftLib.formats;

  managedOption =
    format:
    lib.mkOption {
      default = { };
      description = ''
        System-level ${format.name} configuration files that an application owns and
        writes to, but which should be partially managed declaratively. Each entry
        deep-merges its {option}`settings` into the absolute {option}`target` during
        system activation (via {command}`config-graft`), keeping keys the app wrote
        that aren't managed here and pruning keys dropped from Nix. Removing an
        entry forgets it and leaves its keys in place; set its {option}`settings` to
        `null` for an activation first to remove them.
      '';
      # Each entry's options come from the modules the module `imports`.
      type = lib.types.attrsOf (lib.types.submodule { });
    };

  # The `directory` subcommand option: reconcile a whole `source` tree into an
  # absolute target directory. Distinct from the byte formats (no `settings`).
  directoryOption = lib.mkOption {
    default = { };
    description = ''
      System-level directory *trees* an application owns and writes to, which should
      be partially managed declaratively. Each entry reconciles its {option}`source`
      tree into the absolute {option}`target` during system activation (via
      {command}`config-graft directory`): files the app created are kept,
      files dropped from {option}`source` are pruned, and per-file mode/owner/xattrs
      are reconciled. Removing an entry forgets it and leaves its files in place;
      set its {option}`source` to `null` for an activation first to remove them.
    '';
    type = lib.types.attrsOf (lib.types.submodule { });
  };

  # Each option's entries and their reconcilers, by name: one group per format,
  # then the directories. Values only; never used to build config *keys*. A
  # domain is addressed by path (`systemDomain`): as root, a bare id would be
  # root's own user domain.
  fileGroups = map (
    format:
    let
      option = "environment.${format.optionName}";
      entries = config.environment.${format.optionName};
    in
    {
      inherit format option entries;
      reconcilers = lib.mapAttrs (
        name: entry:
        let
          domain = format.name == "plist" && entry.cfprefsdDomain != null;
          entryFormat = if domain then format.domain else format;
        in
        configGraftLib.entryReconciler {
          inherit option name entry;
          format = entryFormat;
          target = if domain then configGraftLib.systemDomain entry.cfprefsdDomain else entry.target;
          platform = platformBuilder {
            inherit name entry;
            format = entryFormat;
          };
        }
      ) entries;
    }
  ) formats;

  directories = rec {
    option = "environment.managedDirectory";
    entries = config.environment.managedDirectory;
    reconcilers = lib.mapAttrs (
      name: entry:
      configGraftLib.entryReconciler {
        inherit option name entry;
        format = configGraftLib.directoryFormat;
        inherit (entry) target;
        platform = platformBuilder {
          inherit name entry;
          format = configGraftLib.directoryFormat;
        };
      }
    ) entries;
  };

  # One option's entries as `{ option, name, entry, drv, baseLinkPath }`, `drv`
  # the entry's reconciler and `baseLinkPath` where the generation keeps its BASE, for
  # iterating over them.
  entriesOf =
    group:
    lib.mapAttrsToList (name: drv: {
      inherit (group) option;
      inherit name drv;
      entry = group.entries.${name};
      baseLinkPath = "config-graft/${drv.baseLinkPath}";
    }) group.reconcilers;

  declaredEntries = lib.concatMap entriesOf fileGroups;

  # `activeEntries` are the active ones: `activationEntries` are reconciled in
  # activation, `unitEntries` (NixOS `mode = "startPath"`) in their unit.
  activeEntries = builtins.filter (e: e.drv.active) declaredEntries;

  directoryEntries = entriesOf directories;

  # The active entries, every directory included, split by what each reconciles:
  # its `target`, or a `cfprefsdDomain` (which its extension records), whose
  # reconciler's target is the domain.
  targetEntries = builtins.filter (e: !(e.drv.isDomain or false)) (activeEntries ++ directoryEntries);
  domainEntries = builtins.filter (e: e.drv.isDomain or false) activeEntries;

  # Whether an entry is merged somewhere other than activation (a NixOS
  # `"startPath"` entry, as its extension records), so the generation keeps no
  # BASE for it.
  inStartPath = e: e.drv.startPath or false;

  activationEntries = builtins.filter (e: !(inStartPath e)) activeEntries;

  unitEntries = builtins.filter inStartPath activeEntries;

  # Links an entry's BASE into `$out`, under `config-graft`, as its reconciler
  # says (`baseLink`).
  linkBase =
    { name, path }:
    let
      baseLinkPath = "config-graft/${name}";
    in
    ''
      mkdir -p "$(dirname "$out"/${lib.escapeShellArg baseLinkPath})"
      ln -s ${lib.escapeShellArg "${path}"} "$out"/${lib.escapeShellArg baseLinkPath}
    '';

  # Every BASE, linked under `$out/config-graft`: into the toplevel, and (by
  # nixos.nix) into the etc tree as well.
  baseLinks = lib.concatMapStrings (e: linkBase e.drv.baseLink) (
    activationEntries ++ directoryEntries
  );

  # Always holds `config-graft`, even with no entries: an empty one still marks a
  # generation activated with no entries, so the next one's new entries start from
  # an empty BASE rather than falling through to the BASE in the generation being
  # activated.
  baseTree = pkgs.runCommand "config-graft-base" { } ''
    mkdir -p "$out"/config-graft
    ${baseLinks}
  '';

  # Sets `_prev` to an entry's BASE under `_prevRoot`, or empty when that root
  # keeps none for it.
  previousBaseSnippet = baseLinkPath: ''
    _prev=""
    if [[ -n "$_prevRoot" && -e "$_prevRoot"/${lib.escapeShellArg baseLinkPath} ]]; then
      _prev="$_prevRoot"/${lib.escapeShellArg baseLinkPath}
    fi
  '';

  # Whether the wrapper's activation has a dry run (`managed.dryRunCondition`).
  systemDryRun = config.environment.managed.dryRunCondition != null;

  # A single activation script for all managed system files, running each entry's
  # reconciler.
  #
  # A failing entry must not stop the ones after it, yet the activation has to see
  # the failure: the ERR trap records it, every entry still runs, and the script
  # exits non-zero at the end. A failure the body handles in a condition (a skipped
  # entry, a `||`-guarded probe) never trips the trap.
  #
  # BASE comes from the root each wrapper's `managed.previousBaseRoot` sets as
  # `_prevRoot`: where that platform reads the previous generation's BASE. Under
  # the wrapper's `managed.dryRunCondition` (NixOS's dry-activate), every
  # program takes `--dry-run`.
  activationScript = pkgs.writeShellScript "config-graft-activation" (
    config.environment.managed.previousBaseRoot
    + lib.optionalString systemDryRun ''
      _dryRun=
      if ${config.environment.managed.dryRunCondition}; then
        _dryRun=1
      fi
    ''
    + ''
      _failed=0
      trap '_failed=1' ERR
    ''
    + lib.concatMapStrings (
      e:
      previousBaseSnippet e.baseLinkPath
      + configGraftLib.activationLine {
        reconciler = e.drv;
        inherit systemDryRun;
      }
    ) activationEntries
    # An entry whose reconciler has a `bin/activate` (a NixOS start-path entry,
    # which refreshes its seed) runs it with the BASE kept in the previous
    # generation, which its unit's `ExecStartPre` cannot reach.
    + lib.concatMapStrings (
      e:
      previousBaseSnippet e.baseLinkPath
      + "${e.drv}/bin/activate \"$_prev\"${
        configGraftLib.dryRunArgument {
          honourDryRun = false;
          inherit systemDryRun;
        }
      }\n"
    ) (builtins.filter (e: e.drv.apps ? activate) activeEntries)
    + lib.concatMapStrings (
      e:
      previousBaseSnippet e.baseLinkPath
      + configGraftLib.activationLine {
        reconciler = e.drv;
        inherit systemDryRun;
      }
    ) directoryEntries
    + ''
      if (( _failed )); then
        printf "config-graft: a managed entry failed (see above); the others still ran\n" >&2
        exit 1
      fi
    ''
  );
in
{
  # What the wrappers read beside the module: the entries, each as
  # `{ option, name, entry, drv, baseLinkPath }`, the tree of BASE links, and the
  # activation script, which each places into activation.
  inherit
    declaredEntries
    activeEntries
    activationEntries
    unitEntries
    directoryEntries
    baseTree
    activationScript
    ;

  module = {
    imports =
      map (
        format:
        configGraftLib.entryOptions {
          parent = "environment";
          inherit format;
          defaultPackage = config.environment.managed.package;
          targetOption = lib.mkOption {
            type = lib.types.str;
            example = systemTargetExample.${format.name};
            description = "Absolute path of the managed ${format.name} file. Defaults to the attribute name.";
          };
        }
      ) formats
      ++ map (
        format:
        format.optionsModule {
          parent = "environment";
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
            domain in {option}`whileRunning.restart` to quit and relaunch it around
            the reconcile (as {option}`system.primaryUser`), or its process in
            {option}`whileRunning.skip` to leave the domain alone while it runs.
            {option}`target` is ignored in this mode.
          '';
        }
      ) formats
      ++ [
        (configGraftLib.directoryOptions {
          parent = "environment";
          defaultPackage = config.environment.managed.package;
          targetOption = lib.mkOption {
            type = lib.types.str;
            example = "/etc/app";
            description = "Absolute path of the managed directory. Defaults to the attribute name.";
          };
          sourceDescription = ''
            The directory tree reconciled into {option}`target` (a path, or a derivation
            that builds one). Its files' modes/owner become the desired attributes; system
            activation runs as root, so a store-owned (root) tree applies as-is.
          '';
        })
        (configGraftLib.directoryFormat.optionsModule {
          parent = "environment";
          noOwnerDefault = false;
        })
      ];

    options.environment =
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
            Default config-graft package for every `environment.managed*` entry. Defaults
            to this flake's own build; override a single entry with its `package` option.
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

        managed.previousBaseRoot = lib.mkOption {
          type = lib.types.lines;
          internal = true;
          description = ''
            Shell that sets `_prevRoot`, the root the previous generation's BASE
            is read from: each wrapper's one definition of where that is.
          '';
        };

        managed.dryRunCondition = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          internal = true;
          description = ''
            A shell condition under which every entry's programs run with
            `--dry-run`, or null where the platform's activation has no dry run
            (nix-darwin).
          '';
        };

        managed.activationScript = lib.mkOption {
          type = lib.types.package;
          readOnly = true;
          internal = true;
          description = ''
            The script activation runs, which the wrapper hands its activation as a
            store path.
          '';
        };
      };

    config = lib.mkMerge ([
      {
        environment.managed.reconcilers =
          builtins.listToAttrs (
            map (
              group:
              lib.nameValuePair group.format.optionName (lib.filterAttrs (_: drv: drv.active) group.reconcilers)
            ) fileGroups
          )
          // {
            managedDirectory = directories.reconcilers;
          };
        environment.managed.activationScript = activationScript;
      }
      (lib.mkIf (activeEntries != [ ] || directoryEntries != [ ]) {
        # Embed each DESIRED into the toplevel closure at its BASE path (a
        # directory DESIRED is a symlink to its store tree, followed as BASE).
        system.systemBuilderCommands = baseLinks;

      })
      (lib.mkIf (activeEntries != [ ] || directoryEntries != [ ]) {
        warnings = lib.concatMap (e: e.drv.warnings) (activeEntries ++ directoryEntries);

        assertions =
          lib.concatMap (e: e.drv.assertions) (activeEntries ++ directoryEntries)
          # A system entry acts as `system.primaryUser`, which must be set.
          ++ map (e: {
            assertion =
              e.entry.whileRunning.restart == [ ]
              || !pkgs.stdenv.hostPlatform.isDarwin
              || (e.drv.asUser or null) != null;
            message = ''
              ${e.option}."${e.name}".whileRunning.restart is set, but
              system.primaryUser is not: a system entry quits and relaunches the
              app as that user. Set system.primaryUser.
            '';
          }) (activeEntries ++ directoryEntries)
          ++ configGraftLib.mkSharedBaseAssertions {
            entries = map (e: {
              inherit (e) option name;
              base = e.drv.baseLinkPath;
            }) (activationEntries ++ directoryEntries);
          }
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
          ++ configGraftLib.mkSharedTargetAssertions {
            what = "target";
            entries = map (e: {
              inherit (e) option name;
              inherit (e.drv) target;
            }) targetEntries;
          }
          ++ configGraftLib.mkSharedTargetAssertions {
            what = "cfprefsd domain";
            entries = map (e: {
              inherit (e) option name;
              inherit (e.drv) target;
            }) domainEntries;
          }
          ++ (
            # config-graft reconciles a mutable file/tree in place; `environment.etc`
            # symlinks an immutable store path into /etc. Reject a target that is
            # also an etc entry (byte formats and directories alike).
            let
              etcTargets = map (e: "/etc/${e.target}") (lib.attrValues config.environment.etc);
              managedTargets = map (e: e.drv.target) (activeEntries ++ directoryEntries);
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
              the Nix store. An entry reconciled in activation keeps BASE in the
              generation, where BASE would be a link to the live file, so nothing
              dropped from it would ever be pruned. Use a path literal or a store
              path (on NixOS, or set `systemdService` and `mode = "startPath"` to
              merge it in that unit's start path).
            '';
          }) activationEntries;
      })
    ]);
  };
}
