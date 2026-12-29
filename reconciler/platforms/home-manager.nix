# home-manager's reconciler builder over a platform's (`withHomeManager`), which
# its module builds, and what it adds (`homeManagerBase`, its `extendDrvArgs`).
{ extendReconciler }:
rec {
  # BASE under the user's home, which an ordinary user can only make a garbage
  # collector root by registering it with Nix. `nix-store` is the one
  # home-manager's activation has on PATH.
  homeManagerBase =
    _finalAttrs: args:
    let
      # - `baseIsRegistered`: whether the BASE link points at this run's already, and
      #   Nix protects that. It registers a root outside `gcroots` as a symlink to it in
      #   `gcroots/auto`, and a garbage collection keeps what each link listed there
      #   points at by then. The whole path is compared, as a string, and whatever keeps
      #   the list from being read counts as not listed, so a mistake here costs a
      #   needless `nix-store` and never the root. The list is read as lines, a newline
      #   in a name set aside as \001, since `mapfile -d` reads a pipe byte by byte,
      #   which costs more than the rest of a run.
      # - `registerBase`: points the link `$1` at `$2` and registers it. `nix-store`
      #   makes its directory, and prints the link.
      functions = ''
        baseIsRegistered() {
          local LC_ALL=C configGraftRoots
          [[ $(readlink -- "$baseLink") == "$baseRecord" && $baseLink != *[$'\n\001']* ]] || return 1
          configGraftRoots=$(readlink -z -- "''${NIX_STATE_DIR:-/nix/var/nix}"/gcroots/auto/* 2>/dev/null | tr '\0\n' '\n\001')
          [[ $'\n'$configGraftRoots$'\n' == *$'\n'"$baseLink"$'\n'* ]]
        }
        registerBase() { nix-store --realise "$2" --add-root "$1" >/dev/null; }
      '';
    in
    {
      recordPhase = ''
        if [[ -n $baseLink && -n $baseRecord ]] && ! baseIsRegistered; then
          run registerBase "$baseLink" "$baseRecord"
        fi
      '';
    }
    // args
    // {
      passthru = args.passthru or { } // {
        functions = functions + args.passthru.functions or "";
      };
    };

  # A reconciler builder under home-manager: `builder` (a platform's) with
  # `homeManagerBase`.
  withHomeManager = builder: extendReconciler builder { extendDrvArgs = homeManagerBase; };
}
