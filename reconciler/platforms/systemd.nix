# The reconciler builders of a NixOS entry tied to a unit, which NixOS's module
# builds: over Linux's file builder (`mkSystemdReconciler`), and a start-path
# entry's over that (`mkStartPathReconciler`), and what each adds
# (`systemdActivation`, `systemdStartPath`, their `extendDrvArgs`).
{
  lib,
  pkgs,
  extendReconciler,
  mkFileReconciler,
  withLinux,
}:
rec {
  # A file entry tied to the systemd `unit`: its unit's drop-in, whose
  # arguments the NixOS module maps from the entry's options;
  # `credentialId` names the credential a start path reads DESIRED from, and
  # `systemd` and `escapeSystemdExecArgs` are NixOS's. Those two, `baseRoot`,
  # which the BASE link the drop-in hands its programs is under, and `desiredFrom`,
  # the values DESIRED is made from (`{ settings }` or `{ source }`), are the
  # build's alone, so they are no attributes.
  #
  # - `checkUnit` leaves an activation entry alone while `unit` runs:
  #   switch-to-configuration stops a unit whose DESIRED changed before
  #   activation, and boot activates before any unit starts, so a unit still
  #   running had no change. Its state is read from systemctl's output, never
  #   its status: the systemd initrd's chroot prints nothing and exits 0. An entry
  #   that failed when the switch did stop the unit is still not applied, which it
  #   warns about: the link's `entry` is not this entry's hash (`entryHash`). A
  #   link without one, a start path's, is compared by what it and `baseRecord`
  #   hold.
  # - The drop-in, `<unit>.service.d/zz-config-graft-<format>-<BASE name>.conf`,
  #   holds the entry's trigger, a change to which restarts the unit as
  #   `restartTriggers` would, and, in the start path, its `ExecStartPre=` lines
  #   and credential. A start path's trigger is its `bin/reconcile` program, which
  #   the unit runs. An activation entry's is its `entryHash`, which changes with
  #   the entry and not with an update of the tools that merge it. An inactive
  #   entry's holds no key: an empty value would clear the triggers an earlier
  #   drop-in set. systemd reads a unit's drop-ins in file-name order after the unit
  #   file, so the `zz-` runs the merge after NixOS's `overrides.conf` (which holds
  #   `preStart`), and a unit's start-path entries merge in the order of their
  #   format, then their escaped name.
  # - A start path's merge runs as the unit's user, who cannot write the link, so
  #   a second `ExecStartPre=`, `+` for root, records what it applied. A merge that
  #   skipped itself exits 0 too, so the step goes by the marker the merge leaves
  #   (`appliedMarker`).

  systemdActivation =
    finalAttrs:
    args@{
      systemd,
      escapeSystemdExecArgs,
      baseRoot,
      desiredFrom,
      unit ? null,
      credentialId,
      ...
    }:
    let
      withSkip = drv: drv // { whileRunningSkip = drv.whileRunning.skip; };
      # A reconciler no entry has set anything on, whose attributes and phases are
      # the builder's own. It has a unit, since the phase lists go by whether there
      # is one. The builder's own graft looks for a change first when there is an
      # `onChangePhase`, so that is set here, and hashed by itself.
      defaultReconciler = mkSystemdReconciler {
        systemd = null;
        escapeSystemdExecArgs = null;
        baseRoot = null;
        desiredFrom = null;
        unit = "";
        credentialId = null;
        inherit (finalAttrs) onChangePhase;
      };
      # What an activation entry is, as one hash made during evaluation: what its
      # DESIRED comes from (`desiredFrom`), or the DESIRED and next BASE an override
      # put in place of the arguments', and each attribute and phase the entry sets,
      # whose value differs from the builder's own, and its tools beyond the
      # platform's. A hash of values, so an update of what generates DESIRED or
      # merges it changes nothing. A store path among them counts as it is, so an
      # update of a tool the entry itself names does. `decodeEncodeFlags` counts
      # only once an override changed it, less the programs it was built with,
      # whose store paths move with such an update.
      entryHash = builtins.hashString "sha256" (
        builtins.toJSON (
          lib.filterAttrs (name: value: value != (withSkip defaultReconciler).${name} or null) (
            builtins.intersectAttrs (lib.genAttrs (
              lib.subtractLists [
                "baseRecord"
                "decodeEncodeFlags"
                "desired"
                "dryRunPrefix"
              ] finalAttrs.passthru.exportedAttributes
              ++ finalAttrs.passthru.phaseLists
              ++ finalAttrs.passthru.phaseAttrsOf finalAttrs
            ) (_: null)) (withSkip finalAttrs)
          )
          // {
            decodeEncodeFlags =
              if finalAttrs.decodeEncodeFlags == finalAttrs.passthru.programFlags then
                null
              else
                lib.subtractLists finalAttrs.passthru.programFlags finalAttrs.decodeEncodeFlags;
            inherit (finalAttrs) onChangePhase;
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
      reconcile = lib.getExe finalAttrs.passthru.apps.reconcile;
      baseLink = "${baseRoot}/${finalAttrs.baseLinkPath}";
      systemdUnitDropInPath = "lib/systemd/system/${finalAttrs.unit}.service.d/zz-config-graft-${finalAttrs.format}-${finalAttrs.baseKey}.conf";
      systemdUnitDropInFile = pkgs.writeText "zz-config-graft-${finalAttrs.format}.conf" (
        "[Unit]\n"
        + lib.optionalString finalAttrs.active "X-ConfigGraft-Triggers=${
          if finalAttrs.startPath then finalAttrs.passthru.apps.reconcile else entryHash
        }\n"
        + lib.optionalString (finalAttrs.active && finalAttrs.startPath) ''

          [Service]
          ExecStartPre=${
            escapeSystemdExecArgs [
              reconcile
              baseLink
            ]
          }
          LoadCredential=${finalAttrs.credentialId}:${finalAttrs.desired}
          ExecStartPre=+${
            escapeSystemdExecArgs [
              (lib.getExe finalAttrs.passthru.config-graft-base)
              "record"
              "--link"
              baseLink
              "--base"
              finalAttrs.baseRecord
              "--applied"
              finalAttrs.appliedMarker
            ]
          }
        ''
      );
    in
    {
      runtimeInputs = [ systemd ] ++ args.runtimeInputs or [ ];
      inherit unit credentialId;
      startPath = args.startPath or false;
      checkPhases =
        args.checkPhases or ([ "guard" ] ++ lib.optional (finalAttrs.unit != null) "checkUnit");
      preCheckUnit = args.preCheckUnit or "";
      postCheckUnit = args.postCheckUnit or "";
      checkUnitPhase =
        args.checkUnitPhase or ''
          if ! command -v systemctl >/dev/null; then
            warn "Leaving $target alone: systemctl is not on PATH, so whether $unit is running is unknown"
            exit 1
          fi
          unitState=$(systemctl is-active "$unit.service" 2>/dev/null) || true
          case $unitState in
            active | activating | deactivating | reloading | refreshing)
              recordOf() {
                if [[ -e $baseLink/entry ]]; then
                  cat -- "$1/entry"
                else
                  cat -- "$1/target" "$1/base" 2>/dev/null | sha256sum || true
                fi
              }
              notApplied=
              if [[ -n $baseLink && -n $baseRecord && (-n $createIfMissing || -s $target) ]]; then
                recorded=$(recordOf "$baseLink")
                if [[ $recorded != "$(recordOf "$baseRecord")" ]]; then
                  notApplied=1
                fi
              fi
              if [[ -n $notApplied && -n $dryRun ]]; then
                info "Leaving $target alone: $unit is running, and this entry is not applied yet. A switch stops $unit first if the entry changed; otherwise stop it before you switch."
              elif [[ -n $notApplied ]]; then
                warn "Leaving $target alone: $unit is running, so this entry is still not applied. Stop $unit and switch again to apply it."
              elif [[ -n $dryRun ]]; then
                info "Leaving $target alone: $unit is running; a switch stops it first if this entry changed"
              else
                info "Leaving $target alone: $unit is running, and this entry did not change"
              fi
              exit 0
              ;;
          esac
        '';
      buildCommand =
        lib.optionalString (finalAttrs.unit != null) ''
          dropIn=$out/${lib.escapeShellArg systemdUnitDropInPath}
          mkdir -p "$(dirname "$dropIn")"
          ln -s ${systemdUnitDropInFile} "$dropIn"
        ''
        + args.buildCommand or "";
      passthru = args.passthru or { } // {
        systemdUnitDropIn =
          if finalAttrs.unit == null then
            null
          else
            {
              inherit (finalAttrs) unit;
              file = baseNameOf systemdUnitDropInPath;
              text = systemdUnitDropInFile.text;
            };
        entryHash = if finalAttrs.unit == null || finalAttrs.startPath then null else entryHash;
      };
    };

  # A NixOS start-path entry, over `systemdActivation`: it runs as its unit's user
  # with the app stopped, so there is nothing to check first (no `checkPhases`).
  # DESIRED is the unit's credential, read under umask 0077, since it may hold
  # secrets. Once it has applied, it leaves `appliedMarker` beside the target,
  # where the unit's user can write, for the unit's next step, which records it.
  #
  # A DESIRED outside the store has no store path to link, so its contents are kept
  # at `basePath`, beside the target, replaced only once the graft succeeds, so a
  # failed start retries against the old BASE. The link still says what was applied
  # last: `basePath` is BASE only when that is this target from outside the store
  # (no `base`), so one an entry left behind before its DESIRED moved is never
  # taken. A symlink is not followed, since a unit's user owns it.
  systemdStartPath = finalAttrs: args: {
    startPath = true;
    basePath =
      args.basePath or (
        if finalAttrs.desired == null || lib.types.pathInStore.check "${finalAttrs.desired}" then
          null
        else
          besideTarget finalAttrs "base"
      );
    appliedMarker = args.appliedMarker or (besideTarget finalAttrs "applied");
    prePhases = [ "setup" ] ++ args.prePhases or [ ];
    checkPhases = args.checkPhases or [ ];
    preSetup = args.preSetup or "";
    postSetup = args.postSetup or "";
    setupPhase =
      args.setupPhase or ''
        if [[ -z ''${CREDENTIALS_DIRECTORY:-} ]]; then
          echo "config-graft: CREDENTIALS_DIRECTORY is not set; this runs as its unit's ExecStartPre" >&2
          exit 2
        fi
        umask 077
        desired=$CREDENTIALS_DIRECTORY/$credentialId
        run rm -f -- "$appliedMarker"
      '';
    basePhase =
      args.basePhase or (
        ''
          if [[ -z $base && -f $basePath && ! -L $basePath && -L $baseLink && ! -e $baseLink/base ]]; then
            if [[ "$(cat -- "$baseLink/target" 2>/dev/null)" == "$target" ]]; then
              base=$basePath
            fi
          fi
        ''
        + finalAttrs.passthru.linkedBasePhase
      );
    recordPhase =
      args.recordPhase or ''
        if [[ -z $dryRun ]]; then
          if [[ -n $basePath ]]; then
            baseCopy=$(mktemp "$basePath.XXXXXX")
            if ! { cat -- "$desired" >"$baseCopy" && mv -fT -- "$baseCopy" "$basePath"; }; then
              rm -f -- "$baseCopy"
              exit 1
            fi
          fi
          : >"$appliedMarker"
        fi
      '';
  };

  # A file of the start path's own beside its target, `.<name>.config-graft-<kind>`.
  besideTarget =
    attrs: kind: "${dirOf attrs.target}/.${baseNameOf attrs.target}.config-graft-${kind}";

  # A unit entry's reconciler builder: Linux's file builder with
  # `systemdActivation`.
  mkSystemdReconciler = extendReconciler (withLinux mkFileReconciler) {
    excludeDrvArgNames = [
      "systemd"
      "escapeSystemdExecArgs"
      "baseRoot"
      "desiredFrom"
    ];
    extendDrvArgs = systemdActivation;
  };

  # A start-path entry's reconciler builder: `mkSystemdReconciler` with
  # `systemdStartPath`.
  mkStartPathReconciler = extendReconciler mkSystemdReconciler { extendDrvArgs = systemdStartPath; };
}
