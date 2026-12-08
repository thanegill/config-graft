# Linear system module for the NixOS and nix-darwin wrappers, which differ only in
# `activationWiring` (how the reconcile script is placed into activation) and pass
# their own. Declares `environment.managed{Json,Plist,Yaml,Toml}` and reconciles all
# managed system files from a single `config-graft-activation` script, so the whole
# system module reads top to bottom.
#
# Snapshot rationale: each generation embeds its DESIRED into the toplevel closure
# (via `system.systemBuilderCommands`); during activation `/run/current-system`
# still points at the previous generation (the symlink swap is activation's last
# step on both platforms), so the prior snapshot is reachable at
# `/run/current-system/<snapshot>`. Absent on the first switch (or for a newly added
# entry) -> no pruning.
#
# NixOS also activates at every boot, before `/run/current-system` exists, and need
# not boot the generation last activated, so there (`snapshotsInEtc`) the snapshots
# also go into the etc tree, which /etc/static names for the last activated
# generation until this activation's `etc` step repoints it; see `activationScript`
# and nixos.nix. nix-darwin's boot does not run this script.
#
# Plist entries may set `cfprefsdDomain` to reconcile through `cfprefsd` instead of
# editing the file, addressed by path as the system-wide domain under
# /Library/Preferences (`systemDomain`); a build-time assertion requires Darwin.
let
  configGraftLib = import ./.;
  inherit (configGraftLib) formats;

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
  activationWiring,
  restartUser ? null,
  snapshotsInEtc ? false,
  unitScoped ? false,
}:
let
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
      ''
      + lib.optionalString unitScoped ''

        An entry with {option}`systemdService` set is merged only while that
        systemd unit is stopped, and a change to it restarts the unit.
      '';
      type = configGraftLib.entryType {
        inherit
          lib
          pkgs
          format
          ;
        parent = "environment";
        defaultPackage = config.environment.managed.package;
        inherit unitScoped;
        targetOption = lib.mkOption {
          type = lib.types.str;
          example = systemTargetExample.${format.name};
          description = "Absolute path of the managed ${format.name} file. Defaults to the attribute name.";
        };
        cfprefsdDescription = ''
          macOS preference domain backing this system plist (e.g. `com.example.app`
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
      };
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
    type = configGraftLib.directoryEntryType {
      inherit lib pkgs;
      parent = "environment";
      defaultPackage = config.environment.managed.package;
      noOwnerDefault = false;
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
    };
  };

  # Directory entries (all active -- `source` is required), each with its
  # snapshot path and reconcile script. `entry.target` is absolute.
  directoryEntries = lib.mapAttrsToList (name: entry: {
    inherit entry name;
    option = "environment.managedDirectory";
    snapshotRel = "config-graft/managed-directory/${
      configGraftLib.snapshotName {
        inherit lib name;
        option = "environment.managedDirectory";
      }
    }";
    script = configGraftLib.mkDirectoryReconcileScript {
      inherit
        lib
        pkgs
        entry
        restartUser
        ;
      target = entry.target;
    };
  }) config.environment.managedDirectory;

  # An entry with only `unprunedSettings` is active too.
  isActiveEntry = entry: configGraftLib.isActive entry || (entry.unprunedSettings or { }) != { };

  activeByFormat = map (format: {
    inherit format;
    active = lib.filterAttrs (_: isActiveEntry) config.environment.${format.optionName};
  }) formats;

  # The declared entries of every format, flattened, each carrying its snapshot
  # path and DESIRED. Values only; never used to build config *keys*. `allEntries`
  # are the active ones: `entries` are reconciled in activation, `unitEntries`
  # (NixOS `mode = "startPath"`) in their unit.
  declaredEntries = lib.concatMap (
    format:
    lib.mapAttrsToList (name: entry: rec {
      inherit format entry name;
      option = "environment.${format.optionName}";
      snapshotRel = "config-graft/managed-${format.name}/${
        configGraftLib.snapshotName {
          inherit lib name;
          option = "environment.${format.optionName}";
        }
      }";
      # The credential a start-path entry's DESIRED is loaded as (NixOS).
      credential = "config-graft-${format.name}-${
        builtins.substring 0 16 (builtins.hashString "sha256" name)
      }";
      # Where activation leaves the previous generation's snapshot for an entry
      # that has just entered the start path (NixOS). Named by the credential,
      # never by `snapshotName`: systemd did not load a `LoadCredential=` path
      # holding an escape's `\xNN` (the VM test's `enter-path.json`), and the
      # seed silently fell back to `none`.
      seed = "${seedRoot}/${credential}";
      desired = configGraftLib.mkDesired {
        inherit
          lib
          pkgs
          format
          name
          entry
          ;
      };
      unpruned =
        if (entry.unprunedSettings or { }) == { } then
          null
        else
          entry.format.generate (lib.strings.sanitizeDerivationName "managed-${format.name}-${name}-unpruned") entry.unprunedSettings;
    }) config.environment.${format.optionName}
  ) formats;

  allEntries = builtins.filter (e: isActiveEntry e.entry) declaredEntries;

  unitOf = e: e.entry.systemdService or null;

  seedRoot = "/run/config-graft/seeds";

  # A NixOS file entry's `baseFile`, which a start-path merge leaves behind.
  leftoverBaseOf =
    e: if unitScoped && (e.entry.cfprefsdDomain or null) == null then e.entry.baseFile else null;

  # Every entry whose `baseFile` is read: a start-path entry's, and the one
  # activation takes as BASE once an entry has left the start path.
  baseFileEntries = builtins.filter (e: leftoverBaseOf e != null) allEntries;

  # Whether a `source` comes from a build, as `sourceType` requires of an entry
  # that takes BASE from a generation snapshot.
  sourceInStore = source: builtins.isPath source || lib.types.pathInStore.check source;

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
  isOn =
    value:
    builtins.elem value [
      true
      "yes"
      "true"
      "on"
      "1"
    ];

  # Whether a `systemdService` entry is merged in the unit's start path rather
  # than in activation: the entry's own `mode`, never worked out from the unit's
  # options, which only assertions and warnings read.
  inStartPath = e: unitOf e != null && e.entry.mode == "startPath";

  entries = builtins.filter (e: !(inStartPath e)) allEntries;

  # A start-path entry with its `ExecStartPre` script.
  withStartScript =
    e:
    e
    // {
      script = configGraftLib.mkUnitReconcileScript {
        inherit lib pkgs;
        inherit (e)
          credential
          format
          entry
          name
          unpruned
          ;
      };
    };

  unitEntries = map withStartScript (builtins.filter inStartPath allEntries);

  # The units named by any declared entry's `systemdService`, active or not, so
  # a unit whose entries all went inactive keeps a drop-in, now without
  # triggers, whose change restarts it.
  declaredUnits = lib.unique (
    lib.concatMap (
      format:
      builtins.filter (unit: unit != null) (
        map (entry: entry.systemdService or null) (lib.attrValues config.environment.${format.optionName})
      )
    ) formats
  );

  # One systemd drop-in per declared unit,
  # `<unit>.service.d/zz-config-graft.conf`, holding all the module adds to the
  # unit. Nothing goes into `systemd.services`, so an entry's `settings` may
  # read any of it, its own unit's included. switch-to-configuration compares a
  # unit together with its drop-ins, so a change here stops or restarts the unit
  # as its own `stopIfChanged`, `restartIfChanged` and `reloadIfChanged` say, as
  # `restartTriggers` would.
  #
  # Every store DESIRED is in `X-ConfigGraft-Triggers`, so a settings change
  # restarts the unit: a start-path entry merges as it starts, and an activation
  # entry merges while switch-to-configuration has it stopped. A runtime one is
  # not watched; its producer restarts the unit. systemd reads drop-ins after
  # the unit file, in file-name order, and NixOS puts a unit that a package also
  # ships in `overrides.conf`, so the `zz-` keeps the merge's `ExecStartPre`
  # after the unit's own `preStart`, and after any `ExecStartPre=` reset there.
  unitDropins = map (
    unit:
    let
      ofUnit = builtins.filter (e: unitOf e == unit) allEntries;
      startPathEntries = map withStartScript (builtins.filter inStartPath ofUnit);
      triggers = lib.concatMap (
        e:
        lib.optional (e.entry.source == null || sourceInStore e.entry.source) e.desired
        ++ lib.optional (e.unpruned != null) e.unpruned
      ) ofUnit;
      startScript = pkgs.writeShellScript "config-graft-${lib.strings.sanitizeDerivationName unit}" (
        ''
          set -euo pipefail
        ''
        + lib.concatMapStrings (e: "${e.script}\n") startPathEntries
      );
    in
    pkgs.writeTextFile {
      name = "config-graft-${lib.strings.sanitizeDerivationName unit}-dropin";
      destination = "/etc/systemd/system/${unit}.service.d/zz-config-graft.conf";
      text = ''
        [Unit]
        X-ConfigGraft-Triggers=${lib.concatMapStringsSep " " (trigger: "${trigger}") triggers}
      ''
      + lib.optionalString (startPathEntries != [ ]) (
        ''

          [Service]
          ExecStartPre=${startScript}
        ''
        + lib.concatMapStrings (
          e:
          "LoadCredential=${e.credential}:${e.desired}\n"
          + "LoadCredential=${e.credential}-seed:${e.seed}\n"
          + "SetCredential=${e.credential}-seed:none\n"
        ) startPathEntries
      );
    }
  ) declaredUnits;

  # Links one DESIRED into `$out` at its snapshot path.
  linkSnapshot = desired: snapshotRel: ''
    mkdir -p "$(dirname "$out"/${lib.escapeShellArg snapshotRel})"
    ln -s ${lib.escapeShellArg "${desired}"} "$out"/${lib.escapeShellArg snapshotRel}
  '';

  # Every snapshot, linked under `$out/config-graft`: into the toplevel, and on
  # NixOS into the etc tree as well.
  snapshotLinks =
    lib.concatMapStrings (e: linkSnapshot e.desired e.snapshotRel) entries
    + lib.concatMapStrings (
      e:
      linkSnapshot (configGraftLib.directoryDesired {
        inherit pkgs;
        inherit (e) entry;
      }) e.snapshotRel
    ) directoryEntries;

  # Always holds `config-graft`, even with no entries: an empty one still marks a
  # generation activated with no entries, so the next one's new entries start from
  # an empty BASE rather than falling through to their own snapshot.
  snapshotTree = pkgs.runCommand "config-graft-snapshots" { } ''
    mkdir -p "$out"/config-graft
    ${snapshotLinks}
  '';

  # Sets `_prev` to an entry's snapshot under `_prevRoot`, the BASE, or empty when
  # that root has no snapshot for it.
  prevSnapshot = snapshotRel: ''
    _prev=""
    if [[ -n "$_prevRoot" && -e "$_prevRoot"/${lib.escapeShellArg snapshotRel} ]]; then
      _prev="$_prevRoot"/${lib.escapeShellArg snapshotRel}
    fi
  '';

  # A single activation script for all managed system files. The system activation
  # environment has none of home-manager's helpers, so define pass-through `run`,
  # `_i` and `_iWarn` shims (the reconcile body, shared with home-manager, calls
  # them).
  #
  # A failing entry must not stop the ones after it, yet the activation has to see
  # the failure: the ERR trap records it, every entry still runs, and the script
  # exits non-zero at the end. A failure the body handles in a condition (a skipped
  # entry, a `||`-guarded probe) never trips the trap.
  #
  # BASE comes from the first root that applies: the last activated generation's
  # etc tree (`$2`, when it holds `config-graft`), the previous toplevel at
  # `/run/current-system`, the system profile, then the generation being activated
  # (`$1`). nix-darwin passes neither argument, so it reads `/run/current-system`
  # alone: its `etc` step repoints /etc/static before this script runs, and a failed
  # switch must leave BASE where it was for the retry.
  activationScript = pkgs.writeShellScript "config-graft-activation" (
    ''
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
      _failed=0
      trap '_failed=1' ERR

      # The reconcile body (shared with home-manager) calls `run`, `_i` and
      # `_iWarn`. home-manager defines them in its activation context; here there
      # are none, so shim them: `run` executes its arguments, `_i` prints an info
      # line, `_iWarn` a warning on stderr.
      run() { "$@"; }
      _i() {
        _fmt="$1"
        shift
        printf "config-graft: $_fmt\n" "$@"
      }
      _iWarn() {
        _fmt="$1"
        shift
        printf "config-graft: warning: $_fmt\n" "$@" >&2
      }
    ''
    + lib.concatMapStringsSep "\n" (
      e:
      let
        reconcile = configGraftLib.mkEntryReconcileScript {
          inherit lib pkgs restartUser;
          inherit (e) format desired unpruned;
          leftoverBase = leftoverBaseOf e;
          entry =
            if e.entry.cfprefsdDomain or null != null then
              e.entry // { cfprefsdDomain = configGraftLib.systemDomain e.entry.cfprefsdDomain; }
            else
              e.entry;
          target = e.entry.target;
        };
      in
      prevSnapshot e.snapshotRel
      # An entry that has just left the start path has no snapshot. Its leftover
      # `baseFile` is what was last applied, so it is BASE until a merge succeeds
      # and deletes it; it is the unit user's file, so a symlink is not followed.
      # With none, a seed the start path never used is BASE.
      + lib.optionalString (leftoverBaseOf e != null) ''
        if [[ -f ${lib.escapeShellArg (leftoverBaseOf e)} && ! -L ${lib.escapeShellArg (leftoverBaseOf e)} ]]; then
          _prev=${lib.escapeShellArg (leftoverBaseOf e)}
        elif [[ -z "$_prev" && -e ${lib.escapeShellArg e.seed} ]]; then
          _prev=${lib.escapeShellArg e.seed}
        fi
      ''
      + (
        if unitOf e == null then
          reconcile
        else
          # switch-to-configuration stops a unit whose settings changed before
          # activation, and boot activates before any unit starts; a unit still
          # running had no change, and merging under it would be overwritten.
          # The state is read from the output, not the exit status: in a chroot,
          # as the systemd initrd activates, systemctl ignores the request,
          # prints nothing and exits 0.
          ''
            case "$(${config.systemd.package}/bin/systemctl is-active ${lib.escapeShellArg "${unitOf e}.service"} 2>/dev/null)" in
              active | activating | deactivating | reloading | refreshing)
                _i "Leaving %s alone: %s is running and its settings did not change" ${lib.escapeShellArg e.entry.target} ${lib.escapeShellArg (unitOf e)}
                ;;
              *)
                ${reconcile}
                ;;
            esac
          ''
      )
    ) entries
    # A start-path entry with no `baseFile` takes the previous generation's
    # snapshot as BASE: the entry has just entered the start path, and its
    # `ExecStartPre` can no longer reach that generation. Activation copies it
    # root-only, since a store snapshot may resolve to a secret, and the drop-in
    # loads it as a credential. Seeds of entries no longer in the start path go
    # first, so a seed never outlives the move it was made for; a reboot clears
    # the rest, and so does the first activation that finds `baseFile`.
    + lib.optionalString unitScoped ''
      if [[ -d ${seedRoot} ]]; then
        _seeds=(${lib.concatMapStringsSep " " (e: lib.escapeShellArg e.seed) unitEntries})
        while IFS= read -r -d "" _seedFile; do
          _current=0
          for _keep in "''${_seeds[@]}"; do
            if [[ "$_seedFile" == "$_keep" ]]; then
              _current=1
            fi
          done
          if (( ! _current )); then
            ${pkgs.coreutils}/bin/rm -f -- "$_seedFile"
          fi
        done < <(${pkgs.findutils}/bin/find ${seedRoot} -type f -print0)
      fi
    ''
    + lib.concatMapStrings (
      e:
      prevSnapshot e.snapshotRel
      + ''
        if [[ -e ${lib.escapeShellArg e.entry.baseFile} ]]; then
          ${pkgs.coreutils}/bin/rm -f -- ${lib.escapeShellArg e.seed}
        elif [[ -n "$_prev" ]]; then
          if ! { ${pkgs.coreutils}/bin/install -d -m 0700 ${seedRoot} \
            && ${pkgs.coreutils}/bin/install -m 0400 -- "$_prev" ${lib.escapeShellArg e.seed}; }; then
            _iWarn "could not keep the BASE of %s for its first start, which prunes nothing" ${lib.escapeShellArg e.entry.target}
          fi
        fi
      ''
    ) unitEntries
    + lib.concatMapStringsSep "\n" (e: prevSnapshot e.snapshotRel + e.script) directoryEntries
    + ''
      if (( _failed )); then
        printf "config-graft: a managed entry failed (see above); the others still ran\n" >&2
        exit 1
      fi
    ''
  );
in
{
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
    };

  config = lib.mkMerge (
    [
      # Outside the condition below, which runs `isActive` on every entry: an entry
      # whose `source` or `settings` reads `environment.etc` would otherwise recurse
      # into itself while `environment.etc`'s names are worked out.
      {
        environment.etc = lib.mkIf snapshotsInEtc {
          config-graft.source = "${snapshotTree}/config-graft";
        };
      }
      # Always on NixOS, so a generation with no start-path entry left still
      # sweeps the seeds of entries that were.
      (lib.mkIf (unitScoped || entries != [ ] || directoryEntries != [ ]) {
        # Embed each DESIRED into the toplevel closure at its snapshot path (a
        # directory DESIRED is a symlink to its store tree, followed as BASE).
        system.systemBuilderCommands = snapshotLinks;

        # Each wrapper places the activation script its own way (`activationWiring`).
        system.activationScripts = activationWiring activationScript;
      })
      (lib.mkIf (allEntries != [ ] || directoryEntries != [ ]) {
        assertions =
          lib.concatMap (
            { format, active }:
            configGraftLib.mkAssertions {
              inherit
                lib
                pkgs
                format
                active
                ;
              parent = "environment";
            }
          ) activeByFormat
          ++ lib.concatMap (
            { format, active }:
            configGraftLib.mkRestartAssertions {
              inherit lib pkgs restartUser;
              parent = "environment";
              inherit (format) optionName;
              entries = active;
              needsUser = true;
            }
          ) activeByFormat
          ++ configGraftLib.mkRestartAssertions {
            inherit lib pkgs restartUser;
            parent = "environment";
            optionName = "managedDirectory";
            entries = config.environment.managedDirectory;
            needsUser = true;
          }
          ++ configGraftLib.mkSnapshotAssertions {
            inherit lib;
            entries = map (e: {
              inherit (e) option name;
              snapshot = e.snapshotRel;
            }) (entries ++ directoryEntries);
          }
          ++ map (e: {
            assertion = lib.hasPrefix "/" e.entry.target;
            message = ''
              ${e.option}."${e.name}".target is `${e.entry.target}`, which is not an
              absolute path. A system entry's target is used as given; start it with `/`.
            '';
          }) ((builtins.filter (e: (e.entry.cfprefsdDomain or null) == null) allEntries) ++ directoryEntries)
          ++ map (e: {
            assertion = !(lib.hasInfix "/" e.entry.cfprefsdDomain) || lib.hasPrefix "/" e.entry.cfprefsdDomain;
            message = ''
              ${e.option}."${e.name}".cfprefsdDomain is `${e.entry.cfprefsdDomain}`, a path
              that is not absolute. A system domain holding a `/` is used as a path, as
              given; start it with `/`, or give a bare id such as `com.example.app`.
            '';
          }) (builtins.filter (e: (e.entry.cfprefsdDomain or null) != null) allEntries)
          ++ configGraftLib.mkSharedTargetAssertions {
            inherit lib;
            what = "target";
            entries = map (e: e // { target = e.entry.target; }) (
              (builtins.filter (e: (e.entry.cfprefsdDomain or null) == null) allEntries) ++ directoryEntries
            );
          }
          ++ configGraftLib.mkSharedTargetAssertions {
            inherit lib;
            what = "cfprefsd domain";
            entries = map (e: e // { target = configGraftLib.systemDomain e.entry.cfprefsdDomain; }) (
              builtins.filter (e: (e.entry.cfprefsdDomain or null) != null) allEntries
            );
          }
          ++ (
            # config-graft reconciles a mutable file/tree in place; `environment.etc`
            # symlinks an immutable store path into /etc. Reject a target that is
            # also an etc entry (byte formats and directories alike).
            let
              etcTargets = map (e: "/etc/${e.target}") (lib.attrValues config.environment.etc);
              managedTargets = map (e: e.entry.target) (allEntries ++ directoryEntries);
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
            assertion = e.entry.source == null || sourceInStore e.entry.source;
            message = ''
              ${e.option}."${e.name}".source is `${toString e.entry.source}`, a path outside
              the Nix store. An entry reconciled in activation takes BASE from the
              previous generation's snapshot, which would link the live file, so
              nothing dropped from it would ever be pruned. Use a path literal or a
              store path, or set `systemdService` and `mode = "startPath"` to merge
              it in that unit's start path.
            '';
          }) entries
          ++ lib.concatMap (e: [
            {
              assertion = (e.entry.unprunedSettings or { }) == { };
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
          ]) (builtins.filter (e: unitOf e == null) allEntries)
          ++ lib.concatMap (
            e:
            let
              overlap = configGraftLib.overlappingKeys lib e.entry.settings e.entry.unprunedSettings;
            in
            [
              {
                assertion = !(lib.hasSuffix ".service" e.entry.systemdService);
                message = ''
                  ${e.option}."${e.name}".systemdService is
                  `${e.entry.systemdService}`; name the service without `.service`.
                '';
              }
              {
                assertion = e.entry.whileRunning.skip == [ ];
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
          ) (builtins.filter (e: unitOf e != null) allEntries)
          # An activation entry is merged while switch-to-configuration has the
          # unit stopped, which takes all three flags and a unit it may stop; a
          # reload or a restart after activation would let the app's save on stop
          # overwrite the merge. These read the unit's options, which is safe only
          # in an assertion: nothing in `systemd.services` depends on `assertions`.
          ++ lib.concatMap (
            e:
            let
              unit = unitOf e;
              service = serviceOf unit;
              unitDirectory = lib.findFirst (dir: lib.hasPrefix "${dir}/" e.entry.target) null (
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
                  !(isOn (service.unitConfig.RefuseManualStop or false))
                  && !(isOn (service.unitConfig.X-OnlyManualStart or false));
                message = ''
                  ${e.option}."${e.name}" is merged during activation, while
                  switch-to-configuration has `${unit}` stopped, but `${unit}`
                  sets RefuseManualStop or X-OnlyManualStart, so a switch never
                  stops it and the entry would never be merged. Set
                  `mode = "startPath"`.
                '';
              }
              {
                assertion = !(isOn (service.serviceConfig.DynamicUser or false));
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
          ) (builtins.filter (e: unitOf e != null) entries)
          ++ map (e: {
            assertion = lib.hasPrefix "/" e.entry.baseFile;
            message = ''
              ${e.option}."${e.name}".baseFile is `${e.entry.baseFile}`, which is
              not an absolute path.
            '';
          }) baseFileEntries
          # Confinement binds into its chroot only what the unit's own options
          # name, never the drop-in's `ExecStartPre`.
          ++ map (e: {
            assertion = !((serviceOf (unitOf e)).confinement.enable or false);
            message = ''
              ${e.option}."${e.name}" is merged in the start path of
              `${unitOf e}`, which sets confinement.enable: its chroot holds only
              what the unit's own options name, so the merge could not run. Set
              `mode = "activation"`, or turn confinement off.
            '';
          }) unitEntries
          ++ lib.mapAttrsToList (baseFile: sharing: {
            assertion = builtins.length sharing < 2;
            message = ''
              ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing}
              share the baseFile `${baseFile}`, so each would prune against the
              other's DESIRED. Give each its own.
            '';
          }) (builtins.groupBy (e: e.entry.baseFile) baseFileEntries)
          ++ map (e: {
            assertion = !(builtins.elem e.entry.baseFile (map (other: other.entry.target) allEntries));
            message = ''
              ${e.option}."${e.name}".baseFile is `${e.entry.baseFile}`, the target of
              a managed entry. Give it a path of its own.
            '';
          }) baseFileEntries;
      })
    ]
    ++ lib.optional unitScoped {
      # NixOS only: the restart trigger, and a start-path entry's merge.
      systemd.packages = unitDropins;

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
  );
}
