# A byte-format file's reconciler builder over the base (`mkFileReconciler`),
# and what it adds (`fileFormat`, its `extendDrvArgs`).
{
  lib,
  extendReconciler,
  mkBaseReconciler,
}:
rec {
  # A byte-format file (`json`, `yaml`, `toml`, `plist`, `xml`, set as
  # `format`), and what `mkReconciler` starts from: a missing or empty target is
  # a first apply when `createIfMissing`, and the graft takes `configGraftArgs`.
  fileFormat = finalAttrs: args: {
    createIfMissing = args.createIfMissing or true;
    checkTargetPhase =
      args.checkTargetPhase or ''
        info "Reconciling managed $format file $target"
        if [[ -z $createIfMissing && ! -s $target ]]; then
          info "Leaving $target alone: it does not exist yet or is empty"
          exit 0
        fi
      '';
    graftPhase =
      args.graftPhase or ''
        run config-graft "$format" "$target" "$desired" "$base" "''${configGraftArgs[@]}"
      '';
    safetyPhases = {
      graftPhase = "fails when the graft fails, so that BASE is recorded only after a graft that succeeded";
    }
    // lib.optionalAttrs (!finalAttrs.createIfMissing) {
      checkTargetPhase = "leaves a missing or empty target for the app to create";
    }
    // args.safetyPhases or { };
  };

  # A byte-format file's reconciler builder: the base's with `fileFormat`.
  mkFileReconciler = extendReconciler mkBaseReconciler { extendDrvArgs = fileFormat; };
}
