# The builder of each kind of target over the base, and what it adds, its
# `extendDrvArgs`:
# - a byte-format file's (`mkFileReconciler`, `fileFormat`);
# - a `cfprefsdDomain`'s (`mkCfprefsdReconciler`, `cfprefsdExportImport`);
# - a directory tree's (`mkDirectoryReconciler`, `directoryTree`).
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
  # `format`): a missing or empty target is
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
      decodeEncodeFlags = finalAttrs.passthru.programFlags;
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
          ${finalAttrs.passthru.beforeGraft}
          if [[ -n $changed ]]; then
            run ${finalAttrs.passthru.mergeCommand}
            ${finalAttrs.passthru.afterChange}
          fi
        '';
      buildCommand =
        lib.concatMapStrings refusedHooks programPhases
        + lib.optionalString (finalAttrs.decodePhase != "" && finalAttrs.encodePhase == "") ''
          echo '`decode` is set without `encode` (decodePhase without encodePhase), so a write would replace the wrapped file with the plain document. Set `encode`, or to write that document on purpose, set it to: cat -- "$in" >"$out" and add --no-encode-check to args' >&2
          exit 1
        ''
        + args.buildCommand or "";
      passthru = {
        mergeCommand = ''config-graft "$format" "$target" "$desired" "$base" "''${configGraftArgs[@]}" "''${decodeEncodeFlags[@]}"'';
      }
      // args.passthru or { }
      // {
        programFlags = lib.concatLists (
          lib.mapAttrsToList (program: drv: [
            "--${program}"
            (lib.getExe drv)
          ]) programs
        );
        extraApps = programs // args.passthru.extraApps or { };
      };
    };

  # A byte-format file's reconciler builder: the base's with `fileFormat`.
  mkFileReconciler = extendReconciler mkBaseReconciler { extendDrvArgs = fileFormat; };

  # A `cfprefsdDomain`: export the live domain through cfprefsd (not the file,
  # which may be staler than cfprefsd's cache), graft into the export, and import
  # the result. A domain that does not exist yet exports as an empty dictionary
  # with status 0, so a failed or empty export is never a first run, and is
  # skipped (issue #59); for the same reason, without `createIfMissing`, it asks
  # first whether the domain exists, since importing an empty export would create
  # it. The graft writes binary whatever `binary` says: XML would drop the
  # XML-illegal bytes and sub-second dates both `defaults` ends carry. A failed
  # graft never reaches the import, which would rewrite the domain from a stale
  # export. `defaults` comes from the platform, the one that has it, and
  # `cfprefsdDomain` from the module.
  cfprefsdExportImport = finalAttrs: args: {
    format = args.format or "plist";
    isDomain = args.isDomain or true;
    createIfMissing = args.createIfMissing or true;
    postGraftPhases = [ "import" ] ++ args.postGraftPhases or [ ];
    preImport = args.preImport or "";
    postImport = args.postImport or "";
    checkTargetPhase =
      args.checkTargetPhase or ''
        info "Reconciling managed plist domain $target"
        if [[ -z $createIfMissing ]] && ! defaults read "$target" >/dev/null 2>&1; then
          info "Leaving plist domain $target alone: it does not exist"
          exit 0
        fi
        scratch=$(mktemp)
        tempFiles+=("$scratch")
        ${finalAttrs.passthru.readTarget}
      '';
    graftPhase =
      args.graftPhase or ''
        ${finalAttrs.passthru.beforeGraft}
        if [[ -n $changed ]] && ! run ${finalAttrs.passthru.mergeCommand}; then
          warn "Skipping plist domain $target: config-graft failed, so it was left untouched"
          exit 1
        fi
      '';
    importPhase =
      args.importPhase or ''
        if [[ -n $changed ]]; then
          run defaults import "$target" "$scratch"
          ${finalAttrs.passthru.afterChange}
        fi
      '';
    passthru = {
      readTarget = ''
        if ! defaults export "$target" "$scratch"; then
          warn "Skipping plist domain $target: defaults export failed, so it was left untouched"
          exit 0
        fi
        if [[ ! -s $scratch ]]; then
          warn "Skipping plist domain $target: defaults export wrote nothing, so it was left untouched"
          exit 0
        fi
      '';
      mergeCommand = ''config-graft plist "$scratch" "$desired" "$base" --plist-format binary "''${configGraftArgs[@]}"'';
    }
    // args.passthru or { };
  };

  # A `cfprefsdDomain`'s reconciler builder: the base's with
  # `cfprefsdExportImport`.
  mkCfprefsdReconciler = extendReconciler mkBaseReconciler { extendDrvArgs = cfprefsdExportImport; };

  # A tree. A removal (`removing`, from the module) leaves a target that is not
  # a directory alone.
  directoryTree = finalAttrs: args: {
    format = args.format or "directory";
    removing = args.removing or false;
    checkTargetPhase =
      args.checkTargetPhase or ''
        if [[ -z $removing ]]; then
          info "Reconciling managed directory tree $target"
        else
          info "Removing what was last applied to managed directory tree $target"
          if [[ ! -d $target ]]; then
            info "Nothing to remove from $target: it is not a directory"
            exit 0
          fi
        fi
      '';
    graftPhase =
      args.graftPhase or ''
        ${finalAttrs.passthru.beforeGraft}
        if [[ -n $changed ]]; then
          run ${finalAttrs.passthru.mergeCommand}
          ${finalAttrs.passthru.afterChange}
        fi
      '';
    passthru = {
      mergeCommand = ''config-graft directory "''${configGraftArgs[@]}" "$target" "$desired" "$base"'';
    }
    // args.passthru or { };
  };

  # A directory tree's reconciler builder: the base's with `directoryTree`.
  mkDirectoryReconciler = extendReconciler mkBaseReconciler { extendDrvArgs = directoryTree; };
}
