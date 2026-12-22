# The reconciler builders of a NixOS entry tied to a unit, which NixOS's module
# builds: over NixOS's file builder (`mkSystemdReconciler`), and a start-path
# entry's over that (`mkStartPathReconciler`), and what each adds
# (`systemdActivation`, `systemdStartPath`, their `extendDrvArgs`).
{
  lib,
  pkgs,
  extendReconciler,
  mkNixosFileReconciler,
}:
rec {
  # A file entry tied to the systemd `unit`: its unit's drop-in, whose
  # arguments the NixOS module maps from the entry's options;
  # `credentialId` names the credential a start path reads DESIRED from, and
  # `systemd` and `escapeSystemdExecArgs` are NixOS's. Those two, and `baseRoot`,
  # which the BASE link the drop-in hands its programs is under, are the build's
  # alone, so they are no attributes.
  #
  # - `checkUnit` leaves an activation entry alone while `unit` runs:
  #   switch-to-configuration stops a unit whose DESIRED changed before
  #   activation, and boot activates before any unit starts, so a unit still
  #   running had no change. Its state is read from systemctl's output, never
  #   its status: the systemd initrd's chroot prints nothing and exits 0. An entry
  #   that failed when the switch did stop the unit is still not applied, which it
  #   warns about. It compares what the link and `baseRecord` hold, not their
  #   store paths, which an update of nixpkgs moves without restarting anything.
  # - The drop-in, `<unit>.service.d/zz-config-graft-<format>-<BASE name>.conf`,
  #   holds the entry's trigger, a change to which restarts the unit as
  #   `restartTriggers` would, and, in the start path, its `ExecStartPre=` lines
  #   and credential. A start path's trigger is its `bin/reconcile` program, which
  #   the unit runs. An activation entry's is a hash made at build time
  #   (`entryTrigger`), which changes with the entry and not with an update of
  #   the tools that merge it. An inactive entry's holds no key: an
  #   empty value would clear the triggers an earlier drop-in set. systemd reads
  #   a unit's drop-ins in file-name order after the unit file, so the `zz-` runs
  #   the merge after NixOS's `overrides.conf` (which holds `preStart`), and a
  #   unit's start-path entries merge in the order of their format, then their
  #   escaped name.
  # - A start path's merge runs as the unit's user, who cannot write the link, so
  #   a second `ExecStartPre=`, `+` for root, records what it applied, and once the
  #   link is made deletes a leftover `basePath`. A merge that skipped itself exits
  #   0 too, so the step goes by the marker the merge leaves (`appliedMarker`).

  systemdActivation =
    finalAttrs:
    args@{
      systemd,
      escapeSystemdExecArgs,
      baseRoot,
      unit ? null,
      credentialId,
      ...
    }:
    let
      inStore = file: file != null && lib.types.pathInStore.check "${file}";
      withSkip = drv: drv // { whileRunningSkip = drv.whileRunning.skip; };
      # What an activation entry's trigger hashes beside the contents of DESIRED
      # and the next BASE (a DESIRED outside the store counts by its path): each
      # attribute and phase the entry sets, whose value differs from the builder's
      # own, and its tools beyond the platform's. A store path among them counts as
      # it is, so an update of a tool the entry itself names restarts the unit too.
      entryTrigger = pkgs.writeText "config-graft-entry.json" (
        builtins.toJSON (
          lib.filterAttrs (name: value: value != (withSkip defaultReconciler).${name} or null) (
            builtins.intersectAttrs (lib.genAttrs (
              lib.subtractLists (
                [
                  "baseRecord"
                  "decodeEncodeFlags"
                  "dryRunPrefix"
                ]
                ++ lib.optional (inStore finalAttrs.desired) "desired"
              ) finalAttrs.passthru.exportedAttributes
              ++ finalAttrs.passthru.phaseLists
              ++ finalAttrs.passthru.phaseAttrsOf finalAttrs
            ) (_: null)) (withSkip finalAttrs)
          )
          // {
            # A next BASE that is an empty file hashes as none does.
            hasNextBase = finalAttrs.nextBase != null;
            runtimeInputs = lib.subtractLists (
              [ systemd ] ++ defaultReconciler.runtimeInputs
            ) finalAttrs.runtimeInputs;
          }
        )
      );
      contentsOf = file: if inStore file then "${file}" else "/dev/null";
      reconcile = lib.getExe finalAttrs.passthru.apps.reconcile;
      # An attribute the drop-in can't do without, or an error that names it.
      needed =
        attr: use:
        lib.throwIf (finalAttrs.${attr} == null)
          "${finalAttrs.name} is a reconciler for the service `${finalAttrs.unit}`, and needs `${attr}`, ${use}."
          finalAttrs.${attr};
      baseLink = "${baseRoot}/${needed "baseLinkPath" "the path of its BASE link under `baseRoot`"}";
      systemdUnitDropInPath = "lib/systemd/system/${finalAttrs.unit}.service.d/zz-config-graft-${finalAttrs.format}-${needed "baseKey" "which names its drop-in and BASE link"}.conf";
      systemdUnitDropInFile = pkgs.writeText "zz-config-graft-${finalAttrs.format}.conf" (
        "[Unit]\n"
        + lib.optionalString finalAttrs.active "X-ConfigGraft-Triggers=${
          if finalAttrs.startPath then finalAttrs.passthru.apps.reconcile else "@entry@"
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
        ''
        + lib.optionalString (finalAttrs.active && finalAttrs.startPath && finalAttrs.baseRecord != null) ''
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
              "--leftover"
              finalAttrs.basePath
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
      safetyPhases = {
        checkUnitPhase = "leaves the entry alone while its `systemdService` runs, whose app would overwrite the merge";
      }
      // args.safetyPhases or { };
      checkUnitPhase =
        args.checkUnitPhase or ''
          if ! command -v systemctl >/dev/null; then
            warn "Leaving $target alone: systemctl is not on PATH, so whether $unit is running is unknown"
            exit 1
          fi
          unitState=$(systemctl is-active "$unit.service" 2>/dev/null) || true
          case $unitState in
            active | activating | deactivating | reloading | refreshing)
              recordOf() { cat -- "$1/target" "$1/base" 2>/dev/null | sha256sum || true; }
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
        lib.optionalString (finalAttrs.unit != null) (
          ''
            dropIn=$out/${lib.escapeShellArg systemdUnitDropInPath}
            mkdir -p "$(dirname "$dropIn")"
          ''
          + (
            if finalAttrs.active && !finalAttrs.startPath then
              ''
                entry=$(sha256sum ${entryTrigger} ${contentsOf finalAttrs.desired} ${contentsOf finalAttrs.nextBase} \
                  | cut -c 1-64 | sha256sum | cut -c 1-64)
                substitute ${systemdUnitDropInFile} "$dropIn" --subst-var entry
              ''
            else
              ''
                ln -s ${systemdUnitDropInFile} "$dropIn"
              ''
          )
        )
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
              inherit baseLink;
            };
      };
    };

  # A reconciler no entry has set anything on, whose attributes and phases are the
  # builder's own. It has a unit, since the phase lists go by whether there is one.
  defaultReconciler = mkSystemdReconciler {
    systemd = null;
    escapeSystemdExecArgs = null;
    baseRoot = null;
    unit = "";
    credentialId = null;
  };

  # A NixOS start-path entry, over `systemdActivation`: it runs as its unit's user
  # with the app stopped, so there is nothing to check first (no `checkPhases`),
  # and a leftover `basePath` is not its own to delete, since BASE is not recorded
  # yet when it ends (no `postPhases`). DESIRED is the unit's credential, read
  # under umask 0077, since it may hold secrets.
  #
  # Which record it leaves goes by DESIRED: one in the store is the link's, which
  # the unit's next step makes once this leaves `appliedMarker`, beside `basePath`,
  # where the unit's user can write; one outside it has no store path to link, so
  # its contents are kept at `basePath`, replaced only once the graft succeeds, so
  # a failed start retries against the old BASE.
  systemdStartPath = finalAttrs: args: {
    startPath = true;
    appliedMarker = args.appliedMarker or "${finalAttrs.basePath}.applied";
    prePhases = [ "setup" ] ++ args.prePhases or [ ];
    checkPhases = args.checkPhases or [ ];
    postPhases = args.postPhases or [ ];
    preSetup = args.preSetup or "";
    postSetup = args.postSetup or "";
    safetyPhases = {
      setupPhase = "reads DESIRED from the unit's credential, and keeps what the merge writes private";
      recordPhase = "records DESIRED as BASE only once the graft has succeeded, so a failed start retries against the old BASE";
    }
    // args.safetyPhases or { };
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
    recordPhase =
      args.recordPhase or ''
        if [[ -z $dryRun && -n $baseRecord ]]; then
          : >"$appliedMarker"
        elif [[ -z $dryRun ]]; then
          baseCopy=$(mktemp "$basePath.XXXXXX")
          if ! { cat -- "$desired" >"$baseCopy" && mv -fT -- "$baseCopy" "$basePath"; }; then
            rm -f -- "$baseCopy"
            exit 1
          fi
        fi
      '';
  };

  # A unit entry's reconciler builder: NixOS's file builder with
  # `systemdActivation`.
  mkSystemdReconciler = extendReconciler mkNixosFileReconciler {
    excludeDrvArgNames = [
      "systemd"
      "escapeSystemdExecArgs"
      "baseRoot"
    ];
    extendDrvArgs = systemdActivation;
  };

  # A start-path entry's reconciler builder: `mkSystemdReconciler` with
  # `systemdStartPath`.
  mkStartPathReconciler = extendReconciler mkSystemdReconciler { extendDrvArgs = systemdStartPath; };
}
