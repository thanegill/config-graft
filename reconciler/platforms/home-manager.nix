# home-manager's reconciler builder over a platform's (`withHomeManager`), which
# its module builds, and what it adds (`homeManagerBase`, its `extendDrvArgs`).
{ extendReconciler }:
rec {
  # BASE under the user's home, which an ordinary user can only make a garbage
  # collector root by registering it with Nix. `nix-store` is the one
  # home-manager's activation has on PATH.
  homeManagerBase = _finalAttrs: args: {
    recordPhase =
      args.recordPhase or ''
        if [[ -n $baseLink && -n $baseRecord ]]; then
          run config-graft-base record --link "$baseLink" --base "$baseRecord" --add-root
        fi
      '';
  };

  # A reconciler builder under home-manager: `builder` (a platform's) with
  # `homeManagerBase`.
  withHomeManager = builder: extendReconciler builder { extendDrvArgs = homeManagerBase; };
}
