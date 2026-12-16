# The modules' packaged shell scripts, each a `writeShellspecApplication` in its
# own directory (`<name>/{package.nix,<name>.sh,<name>_spec.sh}`), and what builds
# them. The modules call this with their own `pkgs`, by path, so a consumer needs
# no overlay; this flake's `checks` call it too, which is where the suites run.
{ pkgs }:
let
  runShellspec = pkgs.callPackage ./build-support/run-shellspec.nix { };
  writeShellspecApplication = pkgs.callPackage ./build-support/write-shellspec-application.nix {
    inherit runShellspec;
  };
in
{
  inherit writeShellspecApplication;
}
