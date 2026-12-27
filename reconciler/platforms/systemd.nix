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
  # A file entry merged at each start of the systemd service `unit`, as that
  # service's user, while its app is stopped; its arguments are what the NixOS
  # module maps from the entry's options. `credentialId` names the credential
  # it reads DESIRED from, and `systemd` and `escapeSystemdExecArgs` are NixOS's.
  # Those two, `baseRoot`, which the BASE link the drop-in hands its programs is
  # under, and `desiredFrom`, the values DESIRED is made from (`{ settings }` or
  # `{ source }`), are the build's alone, so they are no attributes.
  #
  # - The drop-in, `<unit>.service.d/zz-config-graft-<format>-<BASE name>.conf`,
  #   holds the entry's trigger, `entryHash`, a change to which restarts the unit as
  #   `restartTriggers` would, its `ExecStartPre=` lines and its credential. An
  #   inactive entry's holds no key: an empty value would clear the triggers an
  #   earlier drop-in set. systemd reads a unit's drop-ins in file-name order after
  #   the unit file, so the `zz-` runs the merge after NixOS's `overrides.conf`
  #   (which holds `preStart`), and a unit's entries merge in the order of their
  #   format, then their escaped name.
  # - The merge runs as the unit's user, who cannot write the BASE link, so a second
  #   `ExecStartPre=`, `+` for root, records what it applied. A merge that skipped
  #   itself exits 0 too, so the step goes by the marker the merge leaves beside the
  #   target (`appliedMarker`).
  # - DESIRED is the unit's credential, read under umask 0077, since it may hold
  #   secrets.
  # - A DESIRED outside the store has no store path to link, so its contents are kept
  #   at `basePath`, beside the target, replaced only once the graft succeeds, so a
  #   failed start retries against the old BASE. The link still says what was applied
  #   last: `basePath` is BASE only when that is this target from outside the store
  #   (no `base`), so one an entry left behind before its DESIRED moved is never
  #   taken. A symlink is not followed, since a unit's user owns it.
  systemdService =
    finalAttrs:
    args@{
      systemd,
      escapeSystemdExecArgs,
      baseRoot,
      desiredFrom,
      unit,
      credentialId,
      ...
    }:
    let
      # A reconciler no entry has set anything on, whose attributes and phases are
      # the builder's own. The builder's own graft looks for a change first when
      # there is an `onChangePhase`, so that is set here, and hashed by itself.
      defaultReconciler = mkSystemdReconciler {
        systemd = null;
        escapeSystemdExecArgs = null;
        baseRoot = null;
        desiredFrom = null;
        unit = "";
        target = "";
        credentialId = null;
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
                "baseRecord"
                "decodeEncodeFlags"
                "desired"
                "dryRunPrefix"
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
      baseLink = "${baseRoot}/${finalAttrs.baseLinkPath}";
      systemdUnitDropInPath = "lib/systemd/system/${finalAttrs.unit}.service.d/zz-config-graft-${finalAttrs.format}-${finalAttrs.baseKey}.conf";
      systemdUnitDropInFile = pkgs.writeText "zz-config-graft-${finalAttrs.format}.conf" (
        "[Unit]\n"
        + lib.optionalString finalAttrs.active ''
          X-ConfigGraft-Triggers=${entryHash}

          [Service]
          ExecStartPre=${
            escapeSystemdExecArgs [
              (lib.getExe finalAttrs.passthru.apps.reconcile)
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
      # A file of the entry's own beside its target, `.<name>.config-graft-<kind>`.
      besideTarget =
        kind: "${dirOf finalAttrs.target}/.${baseNameOf finalAttrs.target}.config-graft-${kind}";
    in
    {
      runtimeInputs = [ systemd ] ++ args.runtimeInputs or [ ];
      inherit unit credentialId;
      basePath =
        args.basePath or (
          if finalAttrs.desired == null || lib.types.pathInStore.check "${finalAttrs.desired}" then
            null
          else
            besideTarget "base"
        );
      appliedMarker = args.appliedMarker or (besideTarget "applied");
      prePhases = [ "setup" ] ++ args.prePhases or [ ];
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
      buildCommand = ''
        dropIn=$out/${lib.escapeShellArg systemdUnitDropInPath}
        mkdir -p "$(dirname "$dropIn")"
        ln -s ${systemdUnitDropInFile} "$dropIn"
      ''
      + args.buildCommand or "";
      passthru = args.passthru or { } // {
        systemdUnitDropIn = {
          inherit (finalAttrs) unit;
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
      "baseRoot"
      "desiredFrom"
    ];
    extendDrvArgs = systemdService;
  };
}
