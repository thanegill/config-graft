# One format record per format (`formats`), keyed by its name, which it also holds as
# `name`: JSON's, YAML's and TOML's here, from `documentFormat`'s defaults, the others
# in a file each, a directory tree's among them. A record says what the format is; its
# reconciler builder (`builder`, from `reconciler/formats.nix`); how the entry's options
# map to the builder's arguments (`attributes`, given `{ name, entry }`, which
# `entryReconciler` merges); its own guards on an entry (`assertions`, given
# `{ id, entry, reconciler }`); its own entry options, with their flags, as a
# module `entries.nix` imports (`optionsModule`, given the platform's `parent` and
# what else its options need), beside the ones every entry has (`options.nix`'
# `entryOptions`, or the record's own, a tree's); how it rewrites `settings` before the
# generator (`generatorSettings`); and how it post-processes a DESIRED generated
# from them (`postProcessDesired`). A format whose `settings` or `mergeKeys` mean
# something of its own says so in `settingsNote` and `mergeKeysNote`, which end
# those options' descriptions, and one whose keys can't hold the separator, a space or
# a quote (an XML name) sets `quotesKeys` to false.
# plist's `cfprefsdDomain` record is `formats.plist.domain`. Then the helpers that
# build or check a format's DESIRED, which the records share.
#
# A format's name is also its config-graft subcommand. `settings` is serialized by
# the `pkgs.formats` generator named by `generator` (plist included, via
# `pkgs.formats.plist`).
#
# `pathSeparator` joins a `mergeKeys` scope's path segments, as config-graft's
# `--merge-key PATH=FIELD` reads them for that format.
#
# `emptyDocument` is the DESIRED of an entry whose `settings` is null. It is a
# literal rather than the generator's output, so such an entry does not build its
# format's generator (remarshal, for TOML). XML has none, since a document needs a
# root element, and refuses a null `settings`.
{
  lib,
  pkgs,
  reconciler,
}:
let
  inherit (import ../options.nix { inherit lib pkgs; }) entryOptionsModule directoryOptions;
  sharedLib = import ../../../lib { inherit lib; };
  inherit (sharedLib.lists) heldFlags;
  inherit (sharedLib.strings) hasXmlIllegalChar;
  inherit (sharedLib.attrsets) splitKept;

  # DESIRED store path for one byte-format entry: a pre-built `source` when given,
  # the format's empty document when `settings` is null, otherwise generated from
  # `settings` by the entry's `pkgs.formats` generator, which the format record
  # may post-process (`postProcessDesired`: plist's into a binary plist, XML's to
  # hold a document type). What the generator is handed goes through the record's
  # `generatorSettings` first, so a `format` override gets that too. `settings` is
  # what to write of the entry's own, when a `_keep` marker leaves some of it out.
  mkDesired =
    {
      format,
      name,
      entry,
      settings ? entry.settings,
    }:
    let
      storeName = lib.strings.sanitizeDerivationName "managed-${format.name}-${name}";
      generated = entry.format.generate storeName (format.generatorSettings settings);
    in
    if entry.source != null then
      entry.source
    else if settings == null then
      pkgs.writeText storeName format.emptyDocument
    else
      format.postProcessDesired {
        inherit
          storeName
          entry
          settings
          generated
          ;
      };

  # An entry's `settings` with the `_keep` markers taken out of it (`splitKept`),
  # which neither a `source`, a finished file, nor a null `settings` holds.
  keptSettings =
    entry:
    if entry.source == null && builtins.isAttrs entry.settings then
      splitKept entry.settings
    else
      {
        desired = entry.settings;
        base = entry.settings;
        released = [ ];
        refused = [ ];
      };

  # `key` as `--keep` takes it: quoted when it would not be read as itself.
  keepKey =
    format: key:
    if key == "" || lib.hasPrefix "\"" key || lib.hasInfix format.pathSeparator key then
      builtins.toJSON key
    else
      key;

  # How a byte-format entry's options map to its reconciler's attributes, a
  # domain's included: its format and DESIRED, which holds every kept key's value;
  # `nextBase`, which holds no kept key, so no later run prunes one; and beside its
  # `args` a `--keep` for each key handed to the app, so the run that stops writing
  # one does not prune it either; and its `decode` and `encode` as the phases, each
  # only when set, since a domain's builder has neither. It is active with `settings` or a `source`, inert
  # with `settings = {}` and neither.
  # `createIfMissing` is NixOS's option (true where an entry has none), off for an
  # entry with nothing to write: `settings = null`, which removes what was applied,
  # or `settings` that only hand keys to the app.
  byteAttributes =
    format:
    { name, entry }:
    let
      kept = keptSettings entry;
      documentOf =
        name: settings:
        mkDesired {
          inherit
            format
            name
            entry
            settings
            ;
        };
      nothingToWrite =
        entry.source == null && (entry.settings == null || (kept.desired == { } && kept.released != [ ]));
    in
    {
      format = format.name;
      desired = documentOf name kept.desired;
      nextBase = if kept.base == kept.desired then null else documentOf "${name}-base" kept.base;
      configGraftArgs =
        entry.args
        ++ map (
          path: "--keep=${lib.concatMapStringsSep format.pathSeparator (keepKey format) path}"
        ) kept.released;
      createIfMissing = (entry.createIfMissing or true) && !nothingToWrite;
      active = entry.settings != { } || entry.source != null;
    }
    // lib.optionalAttrs (entry.decode != null) { decodePhase = entry.decode; }
    // lib.optionalAttrs (entry.encode != null) { encodePhase = entry.encode; };

  # `--follow-symlinks` for a file entry's `followSymlinks`.
  followSymlinksArgs = config: lib.optional config.followSymlinks "--follow-symlinks";

  # A `_keep` marker in `settings` that cannot be used, each with where it is and
  # why.
  keepAssertions =
    format:
    { id, entry, ... }:
    let
      kept = keptSettings entry;
      pathOf = path: "`${lib.concatStringsSep format.pathSeparator path}`";
    in
    [
      {
        assertion = kept.refused == [ ];
        message = ''
          ${id} has `settings` with a `_keep` marker that cannot be used:
          ${lib.concatMapStringsSep "\n" (
            refusal: "- at ${pathOf refusal.path}, ${refusal.reason}"
          ) kept.refused}
          A marker is `{ _keep = true; value = ...; }` or `{ _keep = true; }`, in
          place of the value of one key.
        '';
      }
    ];

  # An XML plist DESIRED cannot carry an XML-illegal character, and the reconcile would
  # refuse that write rather than emit a file only Darwin can read.
  xmlPlistAssertions =
    { id, entry, ... }:
    [
      {
        assertion =
          entry.binary || entry.source != null || !(hasXmlIllegalChar (keptSettings entry).desired);
        message = ''
          ${id} has `settings` holding a
          character an XML plist cannot carry (a C0 control other than tab,
          newline or carriage return -- e.g. the ESC 0x1B separators in
          `NSUserKeyEquivalents` -- or U+FFFE or U+FFFF), but `binary` is false,
          so its DESIRED would be generated as XML and the reconcile would
          refuse the write. Set `binary = true` on this entry.
        '';
      }
    ];

  # A format record whose graft passes no `--decode` or `--encode`, with no file
  # to decode or encode, refuses them, whether the entry's options (a domain's) or
  # its `reconciler` sets them.
  noDecodeEncodeAssertions =
    what:
    { id, reconciler, ... }:
    [
      {
        assertion = reconciler.decodePhase or "" == "" && reconciler.encodePhase or "" == "";
        message = ''
          ${id} sets `decode` or `encode`
          (`decodePhase` or `encodePhase` in its `reconciler`), but a
          ${what} entry has no file to decode or encode. Unset them.
        '';
      }
    ];

  shared = {
    inherit
      lib
      pkgs
      reconciler
      entryOptionsModule
      directoryOptions
      heldFlags
      byteAttributes
      followSymlinksArgs
      keptSettings
      keepAssertions
      xmlPlistAssertions
      noDecodeEncodeAssertions
      ;
  };

  # The record of a byte format whose `settings` are the document as it stands, and
  # which has no options of its own but the flag of the shared `followSymlinks`,
  # which plist's record defines only for a file. `facts` holds what is the
  # format's own, or replaces a default.
  documentFormat =
    facts:
    let
      record = {
        generator = record.name;
        fileExtension = record.name;
        pathSeparator = ".";
        builder = reconciler.mkFileReconciler;
        attributes = byteAttributes record;
        assertions = keepAssertions record;
        optionsModule =
          { parent, ... }:
          entryOptionsModule parent record.optionName (
            { config, ... }:
            {
              config.args = followSymlinksArgs config;
            }
          );
        generatorSettings = settings: settings;
        postProcessDesired = { generated, ... }: generated;
      }
      // facts;
    in
    record;
in
{
  formats = {
    json = documentFormat {
      name = "json";
      optionName = "managedJson";
      emptyDocument = "{}";
      settingsExample = {
        theme = "dark";
        editor.fontSize = 14;
      };
    };
    # `yaml_1_2`, not `yaml`: config-graft reads YAML 1.2, and nixpkgs' `yaml` writes
    # 1.1, which leaves strings such as `1e3` or `0o17` unquoted, so they would reach
    # the target as numbers.
    yaml = documentFormat {
      name = "yaml";
      generator = "yaml_1_2";
      optionName = "managedYaml";
      emptyDocument = "{}\n";
      settingsExample = {
        theme = "dark";
        plugins = [ "git" ];
      };
    };
    toml = documentFormat {
      name = "toml";
      optionName = "managedToml";
      emptyDocument = "";
      settingsExample = {
        theme = "dark";
        editor.font_size = 14;
      };
    };
    plist = import ./plist.nix shared;
    xml = import ./xml.nix shared;
    directory = import ./directory.nix shared;
  };

  inherit mkDesired;
}
