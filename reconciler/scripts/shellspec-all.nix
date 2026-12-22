# `checks.<system>.shellspec-all`: every packaged script's spec in one shellspec
# process, without kcov. Each package's checkPhase runs its own spec alone, so a
# spec that leaves state behind for the next spec file (a stub in the directory
# `stub_tool` shares, an exported variable) passes there; here the specs run
# together, as a local run over all of them would. The scripts are the ones
# `default.nix` builds, each with its spec at `<name>/<name>_spec.sh`, which must
# exist, driving `<name>/<name>.sh` through `<NAME>_SH` as writeShellspecApplication
# sets it, with every tool any of their suites gets.
{ pkgs }:
let
  inherit (pkgs) lib;
  scripts = removeAttrs (import ./. { inherit pkgs; }) [ "writeShellspecApplication" ];
in
pkgs.runCommand "config-graft-shellspec-all"
  {
    nativeBuildInputs = lib.unique (
      lib.concatMap (script: script.nativeBuildInputs or [ ]) (lib.attrValues scripts)
    );
    names = lib.attrNames scripts;
    src = lib.fileset.toSource {
      root = ../..;
      fileset = lib.fileset.fileFilter (file: file.hasExt "sh") ./.;
    };
  }
  ''
    cp -r "$src" suite
    chmod -R u+w suite
    cd suite
    # shellspec refuses to run outside a project directory.
    touch .shellspec
    specs=()
    for name in $names; do
      spec=reconciler/scripts/$name/''${name}_spec.sh
      [ -f "$spec" ] || { echo "$name has no spec at $spec"; exit 1; }
      var=$(printf '%s_SH' "$name" | tr 'a-z-' 'A-Z_')
      export "$var=$PWD/reconciler/scripts/$name/$name.sh"
      specs+=("$spec")
    done
    echo "running ''${#specs[@]} specs in one process: ''${specs[*]}"
    shellspec --shell bash --no-banner --fail-no-examples "''${specs[@]}"
    touch "$out"
  ''
