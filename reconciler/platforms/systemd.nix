# NixOS's reconciler builders, which its module builds: a file entry's over
# Linux's file builder (`mkSystemdReconciler`), and a start-path entry's over
# that (`mkStartPathReconciler`), and what each adds (`systemdActivation`,
# `systemdStartPath`, their `extendDrvArgs`).
{
  lib,
  pkgs,
  extendReconciler,
  mkFileReconciler,
  withLinux,
  withNixosDryActivate,
}:
rec {
  # A file entry on NixOS, tied to the systemd `unit` (null for none): its
  # `basePath` and unpruned DESIRED, and its unit's drop-in, each an argument
  # the NixOS module maps from the entry's options; `credentialId` names its
  # credentials and seed under `seedRoot`, and `systemd` and
  # `escapeSystemdExecArgs` are NixOS's. `systemd`, `escapeSystemdExecArgs` and
  # `seedRoot` are the build's alone, so they are no attributes.
  #
  # - `unit` leaves an activation entry alone while that unit runs:
  #   switch-to-configuration stops a unit whose DESIRED changed before
  #   activation, and boot activates before any unit starts, so a unit still
  #   running had no change. Its state is read from systemctl's output, never
  #   its status: the systemd initrd's chroot prints nothing and exits 0.
  # - A `basePath` a start-path merge left is what was last applied, so it is
  #   BASE over the generation's unless it is a symlink (the unit's user owns
  #   it), and it is deleted once both grafts succeed; with neither, an unused
  #   `seed` is BASE. The seed is named by the entry's credential, never by its
  #   BASE key: systemd did not load a `LoadCredential=` path holding an
  #   escape's `\xNN` (the VM test's `enter-path.json`), and the seed silently
  #   fell back to `none`.
  # - `unprunedSettings` is grafted second, with `--no-prune` and no BASE.
  # - The drop-in, `<unit>.service.d/zz-config-graft-<format>-<BASE name>.conf`,
  #   holds the entry's trigger, its `bin/reconcile` program, whose store path
  #   names everything the merge reads, so any change to the entry restarts the
  #   unit as `restartTriggers` would, and, in the start path, its
  #   `ExecStartPre=` and credentials. An inactive entry's holds no key: an
  #   empty value would clear the triggers an earlier drop-in set. systemd reads
  #   a unit's drop-ins in file-name order after the unit file, so the `zz-` runs
  #   the merge after NixOS's `overrides.conf` (which holds `preStart`), and a
  #   unit's start-path entries merge in the order of their format, then their
  #   escaped name.

  systemdActivation =
    finalAttrs:
    args@{
      systemd,
      escapeSystemdExecArgs,
      seedRoot,
      unit ? null,
      basePath ? null,
      credentialId,
      unprunedDesired ? null,
      ...
    }:
    let
      reconcile = lib.getExe finalAttrs.passthru.apps.reconcile;
      systemdUnitDropInPath = "lib/systemd/system/${finalAttrs.unit}.service.d/zz-config-graft-${finalAttrs.format}-${finalAttrs.baseKey}.conf";
      systemdUnitDropInFile = pkgs.writeText "zz-config-graft-${finalAttrs.format}.conf" (
        "[Unit]\n"
        + lib.optionalString finalAttrs.active "X-ConfigGraft-Triggers=${finalAttrs.passthru.apps.reconcile}\n"
        + lib.optionalString (finalAttrs.active && finalAttrs.startPath) ''

          [Service]
          ExecStartPre=${escapeSystemdExecArgs [ reconcile ]}
          LoadCredential=${finalAttrs.credentialId}:${finalAttrs.desired}
          LoadCredential=${finalAttrs.credentialId}-seed:${finalAttrs.seed}
          SetCredential=${finalAttrs.credentialId}-seed:none
        ''
      );
    in
    {
      runtimeInputs = [ systemd ] ++ args.runtimeInputs or [ ];
      preGraftPhases = [ "base" ] ++ args.preGraftPhases or [ ];
      postGraftPhases = [
        "graftUnpruned"
        "cleanup"
      ]
      ++ args.postGraftPhases or [ ];
      preBase = args.preBase or "";
      postBase = args.postBase or "";
      preGraftUnpruned = args.preGraftUnpruned or "";
      postGraftUnpruned = args.postGraftUnpruned or "";
      preCleanup = args.preCleanup or "";
      postCleanup = args.postCleanup or "";
      inherit
        unit
        basePath
        credentialId
        unprunedDesired
        ;
      startPath = args.startPath or false;
      seed = args.seed or "${seedRoot}/${finalAttrs.credentialId}";
      # The unit's check, then the file's (`mkFileReconciler`'s).
      checkTargetPhase =
        args.checkTargetPhase or ''
          if [[ -n $unit ]]; then
            unitState=$(systemctl is-active "$unit.service" 2>/dev/null) || true
            case $unitState in
              active | activating | deactivating | reloading | refreshing)
                info "Leaving $target alone: $unit is running and its settings did not change"
                exit 0
                ;;
            esac
          fi
          info "Reconciling managed $format file $target"
          if [[ -z $createIfMissing && ! -s $target ]]; then
            info "Leaving $target alone: it does not exist yet or is empty"
            exit 0
          fi
        '';
      basePhase =
        args.basePhase or ''
          if [[ -n $basePath ]]; then
            if [[ -f $basePath && ! -L $basePath ]]; then
              base=$basePath
            elif [[ -z $base && -e $seed ]]; then
              base=$seed
            fi
          fi
        '';
      graftUnprunedPhase =
        args.graftUnprunedPhase or ''
          if [[ -n $unprunedDesired ]]; then
            run config-graft "$format" "$target" "$unprunedDesired" --no-prune "''${configGraftArgs[@]}" "''${decodeEncodeFlags[@]}"
          fi
        '';
      cleanupPhase =
        args.cleanupPhase or ''
          if [[ -n $basePath && $base == "$basePath" ]]; then
            run rm -f -- "$base"
            if [[ -z $dryRun ]]; then
              info "Removed $base, the BASE left from its start path"
            fi
          fi
        '';
      safetyPhases = {
        cleanupPhase = "deletes a leftover `basePath` only once both grafts have succeeded";
      }
      // args.safetyPhases or { };
      buildCommand =
        lib.optionalString (finalAttrs.unprunedDesired != null) ''
          ln -s ${lib.escapeShellArg "${finalAttrs.unprunedDesired}"} "$out/share/unpruned-desired"
        ''
        + lib.optionalString (finalAttrs.unit != null) ''
          mkdir -p "$(dirname "$out"/${lib.escapeShellArg systemdUnitDropInPath})"
          ln -s ${systemdUnitDropInFile} "$out"/${lib.escapeShellArg systemdUnitDropInPath}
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
      };
    };

  # A NixOS start-path entry, over `systemdActivation`: it runs as its unit's user
  # with the app stopped, so there is nothing to guard (no `guard` phase) and no
  # unit to ask about.
  # DESIRED and the seed are the unit's credentials, read under umask 0077, since
  # DESIRED may hold secrets. BASE is `basePath`, or, for an entry that has just
  # entered the start path, the seed credential unless it reads `none`.
  # `basePath` is replaced with DESIRED only once both grafts succeed, so a failed
  # start retries against the old one. `bin/activate` refreshes the seed, the
  # BASE kept in the previous generation, while `basePath` is absent, through
  # `config-graft-start-path-seed`, which it puts on PATH.
  systemdStartPath =
    finalAttrs:
    args@{ config-graft-start-path-seed, ... }:
    {
      startPath = true;
      runtimeInputs = [ config-graft-start-path-seed ] ++ args.runtimeInputs or [ ];
      prePhases = [ "setup" ] ++ args.prePhases or [ ];
      # The main sequence without `guard`, and without NixOS's `dryActivate`:
      # its unit's start passes no `--dry-run`.
      phases =
        args.phases or (
          lib.remove "dryActivate" finalAttrs.prePhases
          ++ [ "checkTarget" ]
          ++ finalAttrs.preGraftPhases
          ++ [ "graft" ]
          ++ finalAttrs.postGraftPhases
        );
      # NixOS's dry-activate first, as in `bin/reconcile`'s `prePhases`.
      activatePhases = [
        "dryActivate"
        "seed"
      ]
      ++ args.activatePhases or [ ];
      preSetup = args.preSetup or "";
      postSetup = args.postSetup or "";
      preSeed = args.preSeed or "";
      postSeed = args.postSeed or "";
      safetyPhases = {
        cleanupPhase = "replaces `basePath` with DESIRED only once both grafts have succeeded, so a failed start retries against the old BASE";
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
          seed=$CREDENTIALS_DIRECTORY/$credentialId-seed
        '';
      checkTargetPhase =
        args.checkTargetPhase or ''
          info "Reconciling $target"
          if [[ -z $createIfMissing && ! -s $target ]]; then
            info "Leaving $target alone: it does not exist yet or is empty"
            exit 0
          fi
        '';
      basePhase =
        args.basePhase or ''
          if [[ -e $basePath ]]; then
            base=$basePath
          elif [[ -s $seed && "$(head -c 5 -- "$seed")" != none ]]; then
            base=$seed
            info "$target has no BASE yet; using what activation applied last"
          fi
        '';
      cleanupPhase =
        args.cleanupPhase or ''
          baseCopy=$(mktemp "$basePath.XXXXXX")
          if ! { cat -- "$desired" >"$baseCopy" && mv -fT -- "$baseCopy" "$basePath"; }; then
            rm -f -- "$baseCopy"
            exit 1
          fi
        '';
      seedPhase =
        args.seedPhase or ''
          run config-graft-start-path-seed refresh --seed "$seed" --base-path "$basePath" --target "$target" --base "$base"
        '';
    };

  # A file reconciler builder on NixOS: Linux's file builder with
  # `systemdActivation`.
  mkSystemdReconciler = extendReconciler (withNixosDryActivate (withLinux mkFileReconciler)) {
    excludeDrvArgNames = [
      "systemd"
      "escapeSystemdExecArgs"
      "seedRoot"
    ];
    extendDrvArgs = systemdActivation;
  };

  # A start-path reconciler builder: `mkSystemdReconciler` with
  # `systemdStartPath`. The seed script goes on PATH, so it is no attribute.
  mkStartPathReconciler = extendReconciler mkSystemdReconciler {
    excludeDrvArgNames = [ "config-graft-start-path-seed" ];
    extendDrvArgs = systemdStartPath;
  };
}
