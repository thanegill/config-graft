# Generic list helpers, by kind as nixpkgs' `lib` is, for the reconciler and
# the modules alike.
{ lib }:
{
  # The flags in `args` out of `refused`, each held alone or joined to its value
  # by `=`. nixpkgs' `lib.cli` writes flags but parses none, and `lib.elem`
  # misses the `--flag=value` spelling.
  heldFlags =
    refused: args:
    builtins.filter (flag: lib.any (arg: arg == flag || lib.hasPrefix "${flag}=" arg) args) refused;
}
