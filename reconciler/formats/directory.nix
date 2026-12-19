# A directory tree's reconciler builder over the base
# (`mkDirectoryReconciler`), and what it adds (`directoryTree`, its
# `extendDrvArgs`).
{ extendReconciler, mkBaseReconciler }:
rec {
  # A tree. A removal (`removing`, from the module) leaves a target that is not
  # a directory alone.
  directoryTree = _finalAttrs: args: {
    format = args.format or "directory";
    removing = args.removing or false;
    safetyPhases = {
      graftPhase = "fails when the graft fails, so that `cleanupPhase` runs only after a graft that succeeded";
    }
    // args.safetyPhases or { };
    checkTargetPhase =
      args.checkTargetPhase or ''
        if [[ -z $removing ]]; then
          info "Reconciling managed directory tree $target"
        else
          info "Removing what was last applied to managed directory tree $target"
          if [[ ! -d $target ]]; then
            info "Nothing to remove from $target: it is not a directory"
            exit 0
          fi
        fi
      '';
    graftPhase =
      args.graftPhase or ''
        run config-graft directory "''${configGraftArgs[@]}" "$target" "$desired" "$base"
      '';
  };

  # A directory tree's reconciler builder: the base's with `directoryTree`.
  mkDirectoryReconciler = extendReconciler mkBaseReconciler { extendDrvArgs = directoryTree; };
}
