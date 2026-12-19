# home-manager's reconciler builder over a platform's (`withHomeManager`), which
# its module builds, and what it adds (`homeManagerDryRun`, its
# `extendDrvArgs`).
{ extendReconciler }:
rec {
  # home-manager's dry run: the activation snippet hands `bin/reconcile`
  # `--dry-run` as a second argument, which sets `dryRun`, so `run` prints each
  # command instead.
  homeManagerDryRun = _finalAttrs: args: {
    prePhases = [ "setup" ] ++ args.prePhases or [ ];
    preSetup = args.preSetup or "";
    postSetup = args.postSetup or "";
    setupPhase =
      args.setupPhase or ''
        if [[ ''${2-} == --dry-run ]]; then
          dryRun=1
        fi
      '';
  };

  # A reconciler builder under home-manager: `builder` (a platform's) with its
  # dry run.
  withHomeManager = builder: extendReconciler builder { extendDrvArgs = homeManagerDryRun; };
}
