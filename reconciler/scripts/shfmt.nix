# `checks.<system>.shfmt`: every shell script is formatted as a bare `shfmt`
# leaves it, reading its settings from .editorconfig, which also leaves out the
# specs, so the check and an editor agree.
{ pkgs }:
pkgs.runCommand "config-graft-shfmt"
  {
    nativeBuildInputs = [ pkgs.shfmt ];
    src = pkgs.lib.fileset.toSource {
      root = ../..;
      fileset = pkgs.lib.fileset.unions [
        ../../.editorconfig
        (pkgs.lib.fileset.fileFilter (file: file.hasExt "sh") ./.)
        ../../modules/lib/config-graft-activate.sh
      ];
    };
  }
  ''
    cd "$src"
    shfmt --diff .
    touch $out
  ''
