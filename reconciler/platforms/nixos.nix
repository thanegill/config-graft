# NixOS's reconciler builder for a byte-format file (`mkNixosFileReconciler`), over
# Linux's file builder, and what it adds (`nixosBasePath`, its `extendDrvArgs`).
{
  extendReconciler,
  mkFileReconciler,
  withLinux,
}:
rec {
  # A file entry's `basePath`, the file a start-path merge keeps BASE in when its
  # DESIRED is outside the store. A later run with a DESIRED in the store takes it
  # as BASE over the link's, since it is what was last applied, unless it is a
  # symlink (a unit's user owns it), and deletes it once the graft succeeded and
  # its BASE is recorded, so a failed record loses nothing. `postPhases` is set
  # whole, as `checkPhases` is: a start path's merge ends before its BASE is
  # recorded, so its unit's next step deletes the file instead.
  nixosBasePath =
    finalAttrs:
    args@{
      basePath ? null,
      ...
    }:
    {
      inherit basePath;
      postPhases = args.postPhases or [ "cleanup" ];
      preCleanup = args.preCleanup or "";
      postCleanup = args.postCleanup or "";
      basePhase =
        args.basePhase or (
          ''
            if [[ -z $base && -f $basePath && ! -L $basePath ]]; then
              base=$basePath
            fi
          ''
          + finalAttrs.passthru.linkedBasePhase
        );
      cleanupPhase =
        args.cleanupPhase or ''
          if [[ -n $basePath && $base == "$basePath" && -n $baseRecord ]]; then
            run rm -f -- "$basePath"
            if [[ -z $dryRun ]]; then
              info "Removed $basePath, the BASE left from its start path"
            fi
          fi
        '';
      safetyPhases = {
        cleanupPhase = "deletes a leftover `basePath`, which would stay BASE for good, once the graft has succeeded and its BASE is recorded (`mkNixosFileReconciler` and the builders over it have it)";
      }
      // args.safetyPhases or { };
    };

  # A file reconciler builder on NixOS: Linux's file builder with
  # `nixosBasePath`.
  mkNixosFileReconciler = extendReconciler (withLinux mkFileReconciler) {
    extendDrvArgs = nixosBasePath;
  };
}
