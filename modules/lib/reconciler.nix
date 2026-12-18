# A file entry's `reconciler`: a derivation whose `bin/reconcile` takes
# config-graft's own arguments and runs `config-graft-phases` over the phase
# scripts in its `share/phases`. The flake exports `mkReconciler` partly applied
# (`config-graft.lib.mkReconciler pkgs { ... }`), and the modules build an entry's
# default from it and apply the entry's function with `overrideAttrs`.
let
  # In the order the runner runs them.
  phaseNames = [
    "preDecode"
    "decodePhase"
    "postDecode"
    "preGraft"
    "graftPhase"
    "postGraft"
    "preEncode"
    "encodePhase"
    "postEncode"
  ];
in
{
  # `attrs` are `pkgs.runCommand`'s: each phase is an attribute, a string of
  # shell passed as a file, so `overrideAttrs` can read and replace it, and
  # `runtimeInputs` and `configGraft` are attributes for the same reason. The
  # build shellchecks each phase as it installs it; its first line names the
  # variables the runner sets, which shellcheck would otherwise call unassigned,
  # and fails a run without them.
  mkReconciler =
    { pkgs, configGraft }:
    attrs:
    let
      inherit (pkgs) lib;
      runner =
        (import ../scripts {
          inherit pkgs;
          runSpecs = false;
        }).config-graft-phases;
    in
    pkgs.runCommand (attrs.name or "config-graft-reconciler")
      (
        {
          preDecode = "";
          decodePhase = ''cp -- "$original" "$decoded"'';
          postDecode = "";
          preGraft = "";
          graftPhase = ''config-graft "$@"'';
          postGraft = "";
          preEncode = "";
          encodePhase = ''cp -- "$decoded" "$result"'';
          postEncode = "";
          runtimeInputs = [ ];
          inherit configGraft;
          passAsFile = phaseNames;
        }
        // removeAttrs attrs [ "name" ]
      )
      ''
        mkdir -p "$out/bin" "$out/share/phases"
        for phase in ${toString phaseNames}; do
          text=''${phase}Path
          script=$out/share/phases/$phase.sh
          {
            echo '# shellcheck shell=bash'
            echo ': "''${target:?}" "''${original:?}" "''${decoded:?}" "''${result:?}"'
            cat -- "''${!text}"
          } > "$script"
          ${lib.getExe pkgs.shellcheck-minimal} "$script"
        done
        path=
        for input in $runtimeInputs; do path+=$input/bin:; done
        path+=$configGraft/bin:${pkgs.coreutils}/bin
        {
          echo '#!${pkgs.runtimeShell}'
          printf 'export PATH=%q\n' "$path"
          printf 'exec %q --phases %q -- "$@"\n' ${lib.getExe runner} "$out/share/phases"
        } > "$out/bin/reconcile"
        chmod +x "$out/bin/reconcile"
      '';
}
