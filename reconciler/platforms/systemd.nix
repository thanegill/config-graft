# The reconciler builder of a NixOS entry tied to a systemd service, which
# NixOS's module builds over Linux's file builder (`mkSystemdReconciler`), and
# what it adds (`systemdService`, its `extendDrvArgs`).
{
  lib,
  pkgs,
  extendReconciler,
  mkFileReconciler,
  withLinux,
}:
rec {
  # A file entry merged at each start of the systemd service `unit`, while its app
  # is stopped; its arguments are what the NixOS module maps from the entry's
  # options. `systemd` and `escapeSystemdExecArgs` are NixOS's. Those two,
  # `startDirectory`, where the module links each `bin/reconcile` as the drop-in's
  # `program`, `baseRoot`, which the BASE link the drop-in hands the program is
  # under, `runtimeBaseRoot`, which `basePath` is, and `desiredFrom`, the values
  # DESIRED is made from (`{ settings }` or `{ source }`), are the build's alone, so
  # they are no attributes.
  #
  # - The drop-in, `<unit>.service.d/zz-config-graft-<format>-<BASE name>.conf`,
  #   holds the entry's trigger, `entryHash`, a change to which restarts the
  #   unit as `restartTriggers` would, and its `ExecStartPre=`, which names the
  #   program by its path in `startDirectory`, never the store's: an update of
  #   config-graft or its tools then restarts nothing, and the next start runs
  #   it. An inactive entry's holds no key: an empty value would clear the
  #   triggers an earlier drop-in set. systemd reads a unit's drop-ins in
  #   file-name order after the unit file, so the `zz-` runs the merge after
  #   NixOS's `overrides.conf` (which holds `preStart`), and a unit's entries
  #   merge in the order of their format, then their escaped name.
  # - The program runs as root (`+`), which reads DESIRED and BASE wherever they are
  #   and records BASE. The merge itself runs as the service's user, with the groups
  #   the service has and no capability, so the file is the app's own: `prologue`
  #   makes `asServiceUser`, which runs a command so, and a `config-graft` that goes
  #   through it. That user reads DESIRED and BASE from private copies in `/run`
  #   (`privateCopy`), which the EXIT trap removes and which have fixed names, so that
  #   a start after a killed one replaces what that left. A service with no `User=`
  #   runs as root, so its merge does too.
  # - A DESIRED outside the store has no store path to link, so its contents are kept
  #   at `basePath`, replaced once the graft has succeeded. The link still says what
  #   was applied last: `basePath` is BASE only when that is this target from outside
  #   the store (no `base`).
  systemdService =
    finalAttrs:
    args@{
      systemd,
      escapeSystemdExecArgs,
      startDirectory,
      baseRoot,
      runtimeBaseRoot,
      desiredFrom,
      unit,
      ...
    }:
    let
      # A reconciler no entry has set anything on, whose attributes and phases are
      # the builder's own. The builder's own graft looks for a change first when
      # there is an `onChangePhase`, so that is set here, and hashed by itself.
      defaultReconciler = mkSystemdReconciler {
        systemd = null;
        escapeSystemdExecArgs = null;
        startDirectory = null;
        baseRoot = null;
        runtimeBaseRoot = null;
        desiredFrom = null;
        unit = "";
        inherit (finalAttrs) onChangePhase;
      };
      # What an entry is, as one hash made during evaluation: what its DESIRED comes
      # from (`desiredFrom`), or the DESIRED and next BASE an override put in place of
      # the arguments', and each attribute and phase the entry sets, whose value
      # differs from the builder's own, and its tools beyond the platform's. A hash of
      # values, so an update of what generates DESIRED or merges it changes nothing. A
      # store path among them counts as it is, so an update of a tool the entry itself
      # names does. `decodeEncodeFlags` counts only once an override changed it, less
      # the programs it was built with, whose store paths move with such an update.
      entryHash = builtins.hashString "sha256" (
        builtins.toJSON (
          lib.filterAttrs (name: value: value != defaultReconciler.${name} or null) (
            builtins.intersectAttrs (lib.genAttrs (
              lib.subtractLists [
                "basePath"
                "baseRecord"
                "decodeEncodeFlags"
                "desired"
                "dryRunPrefix"
                "privateCopy"
              ] finalAttrs.passthru.exportedAttributes
              ++ finalAttrs.passthru.phaseLists
              ++ finalAttrs.passthru.phaseAttrsOf finalAttrs
            ) (_: null)) finalAttrs
          )
          // {
            inherit (finalAttrs) onChangePhase;
            decodeEncodeFlags =
              if finalAttrs.decodeEncodeFlags == finalAttrs.passthru.programFlags then
                null
              else
                lib.subtractLists finalAttrs.passthru.programFlags finalAttrs.decodeEncodeFlags;
            desired =
              if finalAttrs.desired == args.desired or null && finalAttrs.nextBase == args.nextBase or null then
                desiredFrom
              else
                { inherit (finalAttrs) desired nextBase; };
            runtimeInputs = lib.subtractLists (
              [ systemd ] ++ defaultReconciler.runtimeInputs
            ) finalAttrs.runtimeInputs;
          }
        )
      );
      systemdUnitDropInPath = "lib/systemd/system/${finalAttrs.unit}.service.d/zz-config-graft-${finalAttrs.format}-${finalAttrs.baseKey}.conf";
      systemdUnitDropInFile = pkgs.writeText "zz-config-graft-${finalAttrs.format}.conf" (
        "[Unit]\n"
        + lib.optionalString finalAttrs.active ''
          X-ConfigGraft-Triggers=${entryHash}

          [Service]
          ExecStartPre=+${
            escapeSystemdExecArgs [
              "${startDirectory}/${finalAttrs.passthru.systemdUnitDropIn.program}"
              "${baseRoot}/${finalAttrs.baseLinkPath}"
            ]
          }
        ''
      );
      # - `checkMounts` fails the start when a mount of the service keeps the step from
      #   recording what it applied where the next one, and Nix, look for it: a `+`
      #   step skips the service's sandbox but not its mounts. The directories it
      #   records in must be the host's (`hostRoot`, PID 1's view, also under
      #   `PrivatePIDs=`), and writable, which a read-only bind of the host's own
      #   is not. Each is resolved first: below `hostRoot` too, a symlink with an
      #   absolute path leads into the step's own view. `basePath`'s counts when this
      #   run writes it, and when it is BASE (`basePathIsBase`), which a run with a
      #   DESIRED in the store prunes against and deletes.
      # - `findServiceUser` sets `serviceUser`, the command that runs another as the
      #   service's user, by what systemd says of the unit, which has filled in a
      #   `DynamicUser`'s ids by now. The groups are those systemd gives the service:
      #   its own, the user's in the group database, unless its own is root's, and
      #   its `SupplementaryGroups`. The database lists a user's groups by name, also
      #   for one it has no entry for, as a `DynamicUser` when a mount hides `/run`.
      #   A service that runs as root keeps root and its
      #   capabilities, so the command only sets its groups, and is empty when it has
      #   none.
      helpers = ''
        cannotMerge() {
          warn "Cannot merge $target at the start of $unit: $1"
          exit 1
        }
        # Whether what was applied last to this target came from outside the store, so
        # that `basePath` holds it.
        basePathIsBase() {
          [[ -e $baseLink && ! -e $baseLink/base ]] && appliedToTarget
        }
        checkMounts() {
          local directory
          local -a recordedIn=()
          if [[ ! -e $hostRoot ]]; then
            cannotMerge "a mount of the service hides /proc, which the merge needs"
          fi
          if [[ -n $baseLink ]]; then
            directory=$(dirname -- "$baseLink")
            (umask 022 && mkdir -p -- "$directory") || true
            recordedIn+=("$(realpath -m -- "$directory")")
          fi
          if [[ -n $baseRecord && ! -e $baseRecord/base ]] || basePathIsBase; then
            directory=$(dirname -- "$basePath")
            mkdir -p -- "$directory" || true
            recordedIn+=("$(realpath -m -- "$directory")")
          fi
          for directory in "''${recordedIn[@]}"; do
            if [[ ! -e $directory && ! -e $hostRoot$directory ]]; then
              cannotMerge "$directory, where the merge records what it applied, could not be made"
            elif [[ ! $directory -ef $hostRoot$directory ]]; then
              cannotMerge "a mount of the service hides $directory, where the merge records what it applied"
            fi
          done
          for directory in "''${recordedIn[@]}" "$(dirname -- "$privateCopy")"; do
            if [[ ! -w $directory ]]; then
              cannotMerge "a mount of the service keeps the merge from writing in $directory"
            fi
          done
        }
        findServiceUser() {
          local shown property userEntry userName groups group getentStatus=0
          local -a properties userGroups
          local -A service=()
          shown=$(systemctl show -p User,UID,GID,SupplementaryGroups "$unit.service") ||
            cannotMerge "systemctl cannot ask systemd for its user, as when a mount of the service hides /run"
          mapfile -t properties <<<"$shown"
          for property in "''${properties[@]}"; do
            if [[ $property == [A-Za-z]*=* ]]; then
              service[''${property%%=*}]=''${property#*=}
            fi
          done
          serviceUid=''${service[UID]-}
          serviceGid=''${service[GID]-}
          if [[ -z ''${service[User]-unknown} || $serviceUid == 0 ]]; then
            serviceUid=0
            if [[ ! $serviceGid =~ ^[0-9]+$ ]]; then
              serviceGid=0
            fi
          fi
          if [[ ! $serviceUid =~ ^[0-9]+$ || ! $serviceGid =~ ^[0-9]+$ ]]; then
            cannotMerge "systemd has no user and group for the service"
          fi
          groups=$serviceGid
          if [[ -n ''${service[User]-} && $serviceGid != 0 ]]; then
            userEntry=$(getent passwd "$serviceUid") || getentStatus=$?
            if ((getentStatus != 0 && getentStatus != 2)); then
              cannotMerge "getent cannot look up the user $serviceUid"
            fi
            userName=''${userEntry%%:*}
            userEntry=$(getent initgroups "''${userName:-''${service[User]}}") ||
              cannotMerge "getent cannot look up the groups of the user $serviceUid"
            read -ra userGroups <<<"$userEntry"
            for group in "''${userGroups[@]:1}"; do
              groups+=,$group
            done
          fi
          for group in ''${service[SupplementaryGroups]-}; do
            groups+=,$group
          done
          if [[ $serviceUid != 0 ]]; then
            copyOwner=(-o "$serviceUid" -g "$serviceGid")
            serviceUser=(setpriv --reuid "$serviceUid" --regid "$serviceGid" --groups "$groups")
            serviceUser+=(--inh-caps=-all --ambient-caps=-all --bounding-set=-all --no-new-privs --)
          elif [[ $groups != 0 ]]; then
            serviceUser=(setpriv --regid "$serviceGid" --groups "$groups" --)
          fi
        }
        # Sets `copied` to a copy of `$1` at `$2` that only the service's user can
        # read, so that what is merged is what is recorded, or on a dry run to `$1`.
        copyForService() {
          copied=$1
          if [[ -z $dryRun ]]; then
            copied=$2
            tempFiles+=("$copied")
            install -T -m 400 "''${copyOwner[@]}" -- "$1" "$copied"
          fi
        }
        asServiceUser() { "''${serviceUser[@]}" "$@"; }
        # shellcheck disable=SC2329
        config-graft() { asServiceUser env config-graft "$@"; }
      '';
    in
    {
      runtimeInputs = [
        systemd
        pkgs.getent
        pkgs.util-linux
      ]
      ++ args.runtimeInputs or [ ];
      inherit unit;
      basePath = args.basePath or "${runtimeBaseRoot}/${finalAttrs.baseLinkPath}";
      hostRoot = args.hostRoot or "/proc/1/root";
      privateCopy = args.privateCopy or "/run/config-graft-${finalAttrs.format}-${finalAttrs.baseKey}";
      basePhase =
        args.basePhase or ''
          if [[ -z $base && -f $basePath ]] && basePathIsBase; then
            base=$basePath
          fi
          ${finalAttrs.passthru.linkedBasePhase}
          if [[ -n $base ]]; then
            copyForService "$base" "$privateCopy-base"
            base=$copied
          fi
        '';
      recordPhase =
        args.recordPhase or ''
          if [[ -n $baseLink && -n $baseRecord ]]; then
            if [[ ! -e $baseRecord/base ]]; then
              run mkdir -p -- "$(dirname -- "$basePath")"
              run install -T -m 600 -- "$desired" "$basePath.new"
              if [[ -L $baseLink ]] && ! appliedToTarget; then
                run rm -f -- "$baseLink"
              fi
              run mv -fT -- "$basePath.new" "$basePath"
            fi
            run config-graft-base record --link "$baseLink" --base "$baseRecord"
            if [[ -e $baseRecord/base ]]; then
              run rm -f -- "$basePath"
            fi
          fi
        '';
      buildCommand = ''
        dropIn=$out/${lib.escapeShellArg systemdUnitDropInPath}
        mkdir -p "$(dirname "$dropIn")"
        ln -s ${systemdUnitDropInFile} "$dropIn"
      ''
      + args.buildCommand or "";
      passthru = args.passthru or { } // {
        prologue = helpers + ''
          umask 077
          serviceUser=()
          copyOwner=()
          if [[ -z $dryRun ]]; then
            checkMounts
            findServiceUser
          fi
          if [[ -n $desired ]]; then
            copyForService "$desired" "$privateCopy-desired"
            desired=$copied
          fi
        '';
        systemdUnitDropIn = {
          inherit (finalAttrs) unit;
          # systemd refuses a program whose path holds a `\`, as an escaped BASE key
          # does, so a `+`, which no key holds, stands for it.
          program = lib.replaceStrings [ "\\" ] [ "+" ] finalAttrs.baseLinkPath;
          file = baseNameOf systemdUnitDropInPath;
          inherit (systemdUnitDropInFile) text;
        };
      };
    };

  # A service entry's reconciler builder: Linux's file builder with
  # `systemdService`.
  mkSystemdReconciler = extendReconciler (withLinux mkFileReconciler) {
    excludeDrvArgNames = [
      "systemd"
      "escapeSystemdExecArgs"
      "startDirectory"
      "baseRoot"
      "runtimeBaseRoot"
      "desiredFrom"
    ];
    extendDrvArgs = systemdService;
  };
}
