# `checks.<system>.config-graft-activate`: the program every activation runs its
# entries with (`../../lib/config-graft-activate.sh`), as the modules build it,
# under shellspec and, on a Linux build, held to `coverageFloor`; and formatted as a
# bare `shfmt` leaves it, which reads .editorconfig as an editor does.
{ pkgs }:
let
  inherit (pkgs) lib;
  inherit (import ../../lib { inherit lib pkgs; }) activate;
  runShellspec = pkgs.callPackage ../../../reconciler/tests/run-shellspec.nix { };
in
pkgs.runCommand "config-graft-activate-spec"
  {
    nativeBuildInputs = [
      pkgs.bash
      pkgs.shellspec
      pkgs.shfmt
    ];
    src = lib.fileset.toSource {
      root = ../../..;
      fileset = lib.fileset.unions [
        ../../../.editorconfig
        ../../lib/config-graft-activate.sh
      ];
    };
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
      shfmt --diff "$src"
      touch "$out"
    ''
  )
