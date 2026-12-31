# What every platform module shares: the options of the entries, one
# `<parent>.managed<Format>` per format record (a tree's among them), the reconciler
# of each entry, and the checks that are the same everywhere. A platform imports the
# `module` this returns, reads the entries beside it, and writes its own checks and
# its own activation.
{
  config,
  lib,
  pkgs,
  # `home` or `environment`: a plain string, since the names of options and of config
  # keys may depend on neither `config` nor `pkgs`.
  parent,
  defaultPackage,
  # What the platform says of a format's option, and its entries' `target` option,
  # each given the format record.
  description,
  targetOption,
  sourceDescription,
  cfprefsdDescription,
  # The path of an entry's file or tree, and a `cfprefsdDomain` as `defaults`
  # addresses it here.
  targetPath,
  domainTarget,
  # The platform's reconciler builder for one entry, `{ entry, format }` (`format`
  # its format record): `{ builder, args }`, the platform's builder over the format
  # record's, and the arguments it adds.
  platformBuilder,
}:
let
  configGraftLib = import ./. { inherit lib pkgs; };
  formats = lib.attrValues configGraftLib.formats;

  # Every entry as `{ option, name, entry, drv }`, `drv` its reconciler. Values
  # only; never used to build config keys.
  declaredEntries = lib.concatMap (
    format:
    lib.mapAttrsToList (
      name: entry:
      let
        domain = (entry.cfprefsdDomain or null) != null;
        entryFormat = if domain then format.domain else format;
        option = "${parent}.${format.optionName}";
      in
      {
        inherit option name entry;
        drv = configGraftLib.entryReconciler {
          inherit option name entry;
          format = entryFormat;
          target = if domain then domainTarget entry.cfprefsdDomain else targetPath entry;
          platform = platformBuilder {
            inherit entry;
            format = entryFormat;
          };
        };
      }
    ) config.${parent}.${format.optionName}
  ) formats;

  activeEntries = builtins.filter (e: e.drv.active) declaredEntries;

  # The active entries, split by what each reconciles: its `target`, or a
  # `cfprefsdDomain`, whose reconciler's target is the domain.
  targetEntries = builtins.filter (e: !(e.drv.isDomain or false)) activeEntries;
  domainEntries = builtins.filter (e: e.drv.isDomain or false) activeEntries;
in
{
  inherit
    declaredEntries
    activeEntries
    targetEntries
    domainEntries
    ;

  module = {
    imports = lib.concatMap (format: [
      ((format.entryOptions or configGraftLib.entryOptions) {
        inherit parent format sourceDescription;
        defaultPackage = config.${parent}.managed.package;
        targetOption = targetOption format;
      })
      (format.optionsModule { inherit parent cfprefsdDescription; })
    ]) formats;

    options.${parent} =
      lib.listToAttrs (
        map (
          format:
          lib.nameValuePair format.optionName (
            lib.mkOption {
              default = { };
              description = description format;
              # Each entry's options come from the modules in `imports`.
              type = lib.types.attrsOf (lib.types.submodule { });
            }
          )
        ) formats
      )
      // {
        managed.package = lib.mkOption {
          type = lib.types.package;
          default = defaultPackage;
          defaultText = lib.literalExpression "config-graft.packages.\${system}.default";
          description = ''
            Default config-graft package for every `${parent}.managed*` entry. Defaults to
            this flake's own build; override a single entry with its `package` option.
          '';
        };

        managed.reconcilers = lib.mkOption {
          type = lib.types.attrsOf (lib.types.attrsOf lib.types.package);
          readOnly = true;
          internal = true;
          description = ''
            Each active entry's reconciler, by option name and entry name: the
            derivation whose `bin/reconcile` reconciles it.
          '';
        };

        managed.entries = lib.mkOption {
          type = lib.types.package;
          readOnly = true;
          internal = true;
          description = ''
            What activation hands `config-graft-activate`: a link to the reconciler of
            each entry it reconciles, and to an empty file for each other declared one.
          '';
        };
      };

    config = {
      ${parent}.managed = {
        reconcilers = lib.genAttrs (map (format: format.optionName) formats) (
          optionName:
          lib.listToAttrs (
            map (e: lib.nameValuePair e.name e.drv) (
              builtins.filter (e: e.option == "${parent}.${optionName}") activeEntries
            )
          )
        );
        entries = configGraftLib.entryTree (map (e: e.drv) declaredEntries);
      };

      assertions =
        lib.concatMap (e: e.drv.reconcilerAssertions) declaredEntries
        ++ lib.concatMap (e: e.drv.assertions) activeEntries
        ++ configGraftLib.mkSharedBaseAssertions {
          entries = map (e: {
            inherit (e) option name;
            base = e.drv.baseLinkPath;
          }) declaredEntries;
        }
        ++ configGraftLib.mkSharedTargetAssertions {
          what = "target";
          entries = map (e: {
            inherit (e) option name;
            inherit (e.entry) target;
          }) targetEntries;
        }
        ++ configGraftLib.mkSharedTargetAssertions {
          what = "cfprefsd domain";
          entries = map (e: {
            inherit (e) option name;
            inherit (e.drv) target;
          }) domainEntries;
        };
    };
  };
}
