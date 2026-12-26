# A `cfprefsdDomain`'s reconciler builder over the base
# (`mkCfprefsdReconciler`), and what it adds (`cfprefsdExportImport`, its
# `extendDrvArgs`).
{ extendReconciler, mkBaseReconciler }:
rec {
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
}
