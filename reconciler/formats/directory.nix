# A directory tree's reconciler builder over the base
# (`mkDirectoryReconciler`), and what it adds (`directoryTree`, its
# `extendDrvArgs`).
{
  lib,
  extendReconciler,
  mkBaseReconciler,
}:
rec {
  # A tree. A removal (`removing`, from the module) leaves a target that is not
  # a directory alone.
  directoryTree = finalAttrs: args: {
    format = args.format or "directory";
    removing = args.removing or false;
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
        ${finalAttrs.passthru.detectChange}
        if [[ -n $changed ]]; then
          run ${finalAttrs.passthru.mergeCommand}
          ${finalAttrs.passthru.afterChange}
        fi
      '';
    passthru = {
      mergeCommand = ''config-graft directory "''${configGraftArgs[@]}" "$target" "$desired" "$base"'';
    }
    // args.passthru or { };
  };

  # A directory tree's reconciler builder: the base's with `directoryTree`.
  mkDirectoryReconciler = extendReconciler mkBaseReconciler { extendDrvArgs = directoryTree; };
}
