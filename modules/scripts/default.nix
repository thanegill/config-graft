# The modules' packaged shell scripts, each a `writeShellspecApplication` in its
# own directory (`<name>/{package.nix,<name>.sh,<name>_spec.sh}`), and what builds
# them. The modules call this with their own `pkgs`, by path, and `runSpecs =
# false`, so a consumer needs no overlay and a switch runs no suite; this flake's
# `checks` call it with the default, which is where the suites run.
{
  pkgs,
  runSpecs ? true,
}:
let
  runShellspec = pkgs.callPackage ./build-support/run-shellspec.nix { };
  writeShellspecApplication = pkgs.callPackage ./build-support/write-shellspec-application.nix {
    inherit runShellspec;
  };
in
{
  inherit writeShellspecApplication;

  config-graft-while-running = pkgs.callPackage ./config-graft-while-running/package.nix {
    inherit writeShellspecApplication runSpecs;
  };

  config-graft-cfprefsd = pkgs.callPackage ./config-graft-cfprefsd/package.nix {
    inherit writeShellspecApplication runSpecs;
  };

  config-graft-file = pkgs.callPackage ./config-graft-file/package.nix {
    inherit writeShellspecApplication runSpecs;
  };

  config-graft-start-path = pkgs.callPackage ./config-graft-start-path/package.nix {
    inherit writeShellspecApplication runSpecs;
  };

  config-graft-start-path-seed = pkgs.callPackage ./config-graft-start-path-seed/package.nix {
    inherit writeShellspecApplication runSpecs;
  };
}
