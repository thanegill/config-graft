# An entry's reconciler as the modules build it (`entryReconciler`), and the
# program every activation runs them with (`activate`, `entryTree`): where the
# modules meet the reconciler (`reconciler/`), whose attributes are its API.
# `entryArgs` maps the entry's options to its builder's arguments; the reconciler
# reads no option.
{ lib, pkgs }:
{
  # An entry's reconciler: one call of its builder, the platform's
  # (`platform.builder`) over its format record's (`builder`: a byte format's,
  # plist's `domain`, or `directoryFormat`'s), with the entry's `package` as its
  # config-graft (`.override`), given `entryArgs` and the platform's arguments
  # (`platform.args`), and the entry's own `reconciler` option on top (null
  # keeps it, a function is applied with `overrideAttrs`). `option` and `name` say
  # which entry it is, and `target` the file, domain or tree. The result carries
  # the entry's `assertions`, which the module collects for the active entries, and
  # its `reconcilerAssertions`, for every declared one, since an inactive entry
  # keeps its BASE link and its unit's drop-in.
  entryReconciler =
    {
      option,
      name,
      entry,
      format,
      target,
      platform ? {
        inherit (format) builder;
        args = { };
      },
    }:
    let
      id = "${option}.\"${name}\"";
      baseKey = (import ./base-key.nix { inherit lib; }).baseKey { inherit option name; };
      # Where its BASE link goes under the platform's BASE root.
      baseLinkPath = "${format.name}/${baseKey}";
      # The entry's options as the builder's arguments: those every entry has,
      # those only Darwin's builder has, then its format record's (`attributes`).
      entryArgs = {
        name = lib.strings.sanitizeDerivationName "config-graft-reconciler-${name}";
        inherit target baseKey;
        inherit (entry) skipIfRunning;
        configGraftArgs = entry.args;
        inherit baseLinkPath;
      }
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
        inherit (entry) restartIfChanged quitTimeout;
      }
      // format.attributes { inherit name entry; };
      built = (platform.builder.override { config-graft = entry.package; }) (entryArgs // platform.args);
      reconciler = if entry.reconciler == null then built else built.overrideAttrs entry.reconciler;
      # What says where the entry lives and which entry it is: its checks, its BASE
      # link, which the sweep spares, and its unit's drop-in go by these.
      moved = builtins.filter (attr: (reconciler.${attr} or null) != (built.${attr} or null)) [
        "target"
        "unit"
        "baseKey"
        "baseLinkPath"
        "basePath"
      ];
    in
    lib.extendDerivation true {
      reconcilerAssertions = lib.optional (entry.reconciler != null) {
        assertion = moved == [ ];
        message = ''
          ${id}.reconciler changes ${lib.concatMapStringsSep ", " (attr: "`${attr}`") moved}, which
          the module sets from the entry's options, and which say where the entry
          lives. Leave that out of the function, and change the options instead.
        '';
      };
      # Its format record's guards, then its options'.
      assertions =
        let
          context = { inherit id entry reconciler; };
        in
        format.assertions context ++ (import ./options.nix { inherit lib pkgs; }).entryAssertions context;
    } reconciler;

  # `config-graft-activate <entries> <BASE root> [--dry-run]`, whose first line says
  # what it does with them.
  activate = pkgs.writeShellApplication {
    name = "config-graft-activate";
    runtimeInputs = [ pkgs.coreutils ];
    text = builtins.readFile ./config-graft-activate.sh;
  };

  # Its `<entries>`, from the reconciler of every declared entry, by the path of its
  # BASE link: the ones activation runs, and an empty file for one that has nothing
  # to apply, or that its unit's start runs.
  entryTree =
    reconcilers:
    pkgs.linkFarm "config-graft-entries" (
      map (drv: {
        name = drv.baseLinkPath;
        path = if drv.active && !(drv ? systemdUnitDropIn) then drv else pkgs.emptyFile;
      }) reconcilers
    );
}
