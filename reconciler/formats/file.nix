# A byte-format file's reconciler builder over the base (`mkFileReconciler`),
# and what it adds (`fileFormat`, its `extendDrvArgs`).
{
  lib,
  pkgs,
  extendReconciler,
  mkBaseReconciler,
}:
let
  # The phases `fileFormat` builds into programs of their own, not run phases.
  programPhases = [
    "decode"
    "encode"
  ];

  # A decode or encode program's script, which turns config-graft's contract
  # (stdin, stdout and `CONFIG_GRAFT_*`) into the phases': the input file as `$1`
  # and `$in`, TARGET's bytes as read as `$2` and `$original`, and the output
  # written to `$out`. Decode's input is the original; encode's is the merged
  # document, saved from stdin. The other `CONFIG_GRAFT_*` variables get short
  # names (a relative path made absolute, for the `cd` that follows), and the
  # phases run in a private working directory with their stdout sent to stderr,
  # so a stray `echo` cannot corrupt what config-graft reads. `$out` is only a
  # name there, not the build's output and not created, since some tools refuse
  # to overwrite a file; one the phases leave missing prints nothing, which
  # config-graft refuses.
  decodeEncodeText =
    attrs: program:
    ''
      target=''${CONFIG_GRAFT_TARGET-}
      targetResolved=''${CONFIG_GRAFT_TARGET_RESOLVED-}
      for path in target targetResolved; do
        if [[ -n ''${!path} && ''${!path} != /* ]]; then
          printf -v "$path" '%s/%s' "$PWD" "''${!path}"
        fi
      done
      format=''${CONFIG_GRAFT_FORMAT-}
      firstApply=''${CONFIG_GRAFT_FIRST_APPLY-}
      original=''${CONFIG_GRAFT_ORIGINAL-}
      : "''${desired=}" "''${base=}" "''${dryRun=}"
      workDir=$(mktemp -d)
      trap 'rm -rf -- "$workDir"' EXIT
      cd "$workDir"
    ''
    + (
      if program == "decode" then
        ''
          in=$original
        ''
      else
        ''
          in=$workDir/in
          cat >"$in"
        ''
    )
    + ''
      out=$workDir/out
      export target targetResolved format firstApply original desired base dryRun in out
      set -- "$in" "$original"
      {
      ${attrs.passthru.phaseText attrs program}
      } >&2
      if [[ -e $out ]]; then
        cat -- "$out"
      fi
    '';

in
rec {

  # A byte-format file (`json`, `yaml`, `toml`, `plist`, `xml`, set as
  # `format`), and what `mkReconciler` starts from: a missing or empty target is
  # a first apply when `createIfMissing`, and the graft takes `configGraftArgs`,
  # with `decodePhase` and `encodePhase`, each with its hooks, built into
  # `bin/decode` and `bin/encode` and passed to it as `--decode` and `--encode`,
  # each only when set. A hook set without its phase is refused, since there
  # would be no program to run it in, and so is a decode without an encode, as
  # config-graft refuses it: a write would leave the bare document.
  fileFormat =
    finalAttrs: args:
    let
      programs =
        lib.genAttrs (builtins.filter (program: finalAttrs."${program}Phase" != "") programPhases)
          (
            program:
            pkgs.writeShellApplication {
              name = "${finalAttrs.name}-${program}";
              runtimeInputs = finalAttrs.passthru.tools ++ finalAttrs.runtimeInputs;
              text = decodeEncodeText finalAttrs program;
            }
          );
      refusedHooks =
        program:
        let
          hooks = finalAttrs.passthru.hooksOf program;
          pre = builtins.elemAt hooks 0;
          post = builtins.elemAt hooks 2;
        in
        lib.optionalString
          (finalAttrs."${program}Phase" == "" && (finalAttrs.${pre} != "" || finalAttrs.${post} != ""))
          ''
            echo "${pre} or ${post} is set without ${program}Phase, so there is no ${program} program to run it in" >&2
            exit 1
          '';
    in
    {
      decodePhase = args.decodePhase or "";
      preDecode = args.preDecode or "";
      postDecode = args.postDecode or "";
      encodePhase = args.encodePhase or "";
      preEncode = args.preEncode or "";
      postEncode = args.postEncode or "";
      createIfMissing = args.createIfMissing or true;
      decodeEncodeFlags = lib.concatLists (
        lib.mapAttrsToList (program: drv: [
          "--${program}"
          (lib.getExe drv)
        ]) programs
      );
      checkTargetPhase =
        args.checkTargetPhase or ''
          info "Reconciling managed $format file $target"
          if [[ -z $createIfMissing && ! -s $target ]]; then
            info "Leaving $target alone: it does not exist yet or is empty"
            exit 0
          fi
        '';
      graftPhase =
        args.graftPhase or ''
          run config-graft "$format" "$target" "$desired" "$base" "''${configGraftArgs[@]}" "''${decodeEncodeFlags[@]}"
        '';
      safetyPhases = {
        graftPhase = "fails when the graft fails, so that BASE is recorded only after a graft that succeeded";
      }
      // lib.optionalAttrs (!finalAttrs.createIfMissing) {
        checkTargetPhase = "leaves a missing or empty target for the app to create";
      }
      // args.safetyPhases or { };
      buildCommand =
        lib.concatMapStrings refusedHooks programPhases
        + lib.optionalString (finalAttrs.decodePhase != "" && finalAttrs.encodePhase == "") ''
          echo 'decodePhase is set without encodePhase, so a write would replace the wrapped file with the plain document. Set encodePhase, or to write that document on purpose, set it to: cat -- "$in" >"$out" and add --no-encode-check to args' >&2
          exit 1
        ''
        + args.buildCommand or "";
      passthru = args.passthru or { } // {
        extraApps = programs // args.passthru.extraApps or { };
      };
    };

  # A byte-format file's reconciler builder: the base's with `fileFormat`.
  mkFileReconciler = extendReconciler mkBaseReconciler { extendDrvArgs = fileFormat; };
}
