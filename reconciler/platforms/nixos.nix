# NixOS's reconciler builder over a platform's (`withNixosDryActivate`), which
# the NixOS module builds for every entry, and what it adds
# (`nixosDryActivate`, its `extendDrvArgs`).
{ extendReconciler }:
rec {
  # `nixos-rebuild dry-activate`: the activation hands each program `--dry-run`
  # as a second argument under `NIXOS_ACTION=dry-activate`, which sets `dryRun`,
  # so `run` reports each command it would run, in the "would ..." words NixOS's
  # own dry activation prints, instead of running it. A phase runs it first, in
  # `bin/reconcile`'s `prePhases` and, for a start path, `bin/activate`'s
  # `activatePhases`.
  nixosDryActivate = _finalAttrs: args: {
    prePhases = [ "dryActivate" ] ++ args.prePhases or [ ];
    preDryActivate = args.preDryActivate or "";
    postDryActivate = args.postDryActivate or "";
    dryActivatePhase =
      args.dryActivatePhase or ''
        if [[ ''${2-} == --dry-run ]]; then
          dryRun=1
          dryRunReport() { info "would run $*"; }
        fi
      '';
  };

  # A reconciler builder on NixOS: `builder` (a platform's) with
  # `nixosDryActivate`.
  withNixosDryActivate = builder: extendReconciler builder { extendDrvArgs = nixosDryActivate; };
}
