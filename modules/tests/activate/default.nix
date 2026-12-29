# `checks.<system>.config-graft-activate`: the program every activation runs its
# entries with (`../../lib/config-graft-activate.sh`), as the modules build it,
# under shellspec and, on a Linux build, held to `coverageFloor`.
{ pkgs }:
let
  inherit (pkgs) lib;
  inherit (import ../../lib { inherit lib pkgs; }) activate;
  runShellspec = pkgs.callPackage ../../../reconciler/scripts/build-support/run-shellspec.nix { };
in
pkgs.runCommand "config-graft-activate-spec"
  {
    nativeBuildInputs = [
      pkgs.bash
      pkgs.shellspec
    ];
    passthru.program = activate;
  }
  (
    runShellspec {
      spec = ./config-graft-activate_spec.sh;
      specPath = "modules/tests/activate/config-graft-activate_spec.sh";
      preRun = ''
        export CONFIG_GRAFT_ACTIVATE=${lib.getExe activate}
      '';
      coverageSubject = lib.getExe activate;
      coverageFloor = 100;
    }
    + ''
      touch "$out"
    ''
  )
