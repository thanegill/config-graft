# The tools a platform hands its reconcilers with `.override` that nixpkgs has
# no package for.
{ pkgs }:
{
  # A Darwin tool under /usr/bin as a package, so a reconciler finds it by name on
  # PATH: nixpkgs has no package for Apple's `/usr/bin/pgrep` or
  # `/usr/bin/defaults`.
  usrBin = tool: pkgs.writeShellScriptBin tool ''exec /usr/bin/${tool} "$@"'';
}
