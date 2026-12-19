# One format record per byte format (`formats`), keyed by its name, which it also
# holds as `name`, each in its own file: what it is; its reconciler builder
# (`builder`, from `reconciler/formats/`); how the entry's options map to the
# builder's arguments (`attributes`, given `{ name, entry }`, which
# `entryReconciler` merges);
# its own guards on an entry (`assertions`, given
# `{ id, entry, reconciler }`); its own entry options, with their flags, as a
# module the platform modules import (`optionsModule`, given the platform's
# `parent` and what else its options need); and how it post-processes a
# DESIRED generated from `settings` (`postProcessDesired`).
# plist's `cfprefsdDomain` record is `formats.plist.domain`, and a tree's is
# `directoryFormat`. Then the helpers that build or check a format's DESIRED, which
# the records share.
#
# A format's name is also its config-graft subcommand. `settings` is serialized by
# the `pkgs.formats` generator named by `generator` (plist included, via
# `pkgs.formats.plist`).
#
# YAML's is `yaml_1_2`, not `yaml`: config-graft reads YAML 1.2, and nixpkgs'
# `yaml` writes 1.1, which leaves strings such as `1e3` or `0o17` unquoted, so they
# would reach the target as numbers.
#
# `pathSeparator` joins a `mergeKeys` scope's path segments, as config-graft's
# `--merge-key PATH=FIELD` reads them for that format.
#
# `emptyDocument` is the DESIRED of an entry whose `settings` is null. It is a
# literal rather than the generator's output, so such an entry does not build its
# format's generator (remarshal, for TOML).
{
  lib,
  pkgs,
  reconciler,
}:
let
  inherit (import ../options.nix { inherit lib pkgs; }) entryOptionsModule;
  inherit (import ../../../lib/lists.nix { inherit lib; }) heldFlags;
  inherit (import ../../../lib/strings.nix { inherit lib; }) hasXmlIllegalChar;

  # DESIRED store path for one byte-format entry: a pre-built `source` when given,
  # the format's empty document when `settings` is null, otherwise generated from
  # `settings` by the entry's `pkgs.formats` generator, which the format record
  # may post-process (`postProcessDesired`: plist's into a binary plist).
  mkDesired =
    {
      format,
      name,
      entry,
    }:
    let
      storeName = lib.strings.sanitizeDerivationName "managed-${format.name}-${name}";
      generated = entry.format.generate storeName entry.settings;
    in
    if entry.source != null then
      entry.source
    else if entry.settings == null then
      pkgs.writeText storeName format.emptyDocument
    else
      format.postProcessDesired { inherit storeName entry generated; };

  # How a byte-format entry's options map to its reconciler's attributes, a
  # domain's included: its format and DESIRED; with `settings = null` it
  # removes what was applied, so a missing target is not created; and it is
  # active with `settings` or a `source` (or NixOS's `unprunedSettings`), inert
  # with `settings = {}` and neither.
  # `createIfMissing` is NixOS's option (true where an entry has none), off with
  # `settings = null`.
  byteAttributes =
    format:
    { name, entry }:
    {
      format = format.name;
      desired = mkDesired { inherit format name entry; };
      createIfMissing =
        (entry.createIfMissing or true) && !(entry.source == null && entry.settings == null);
      active = entry.settings != { } || entry.source != null || (entry.unprunedSettings or { }) != { };
    };

  # `--follow-symlinks` for a file entry's `followSymlinks`.
  followSymlinksArgs = config: lib.optional config.followSymlinks "--follow-symlinks";

  # The options module of a byte format with no options of its own: the flag of
  # the shared `followSymlinks`, which plist's record defines only for a file.
  fileOptionsModule =
    optionName:
    { parent, ... }:
    entryOptionsModule parent optionName (
      { config, ... }:
      {
        config.args = followSymlinksArgs config;
      }
    );

  # An XML DESIRED cannot carry an XML-illegal character, and the reconcile would
  # refuse that write rather than emit a file only Darwin can read (a `source`
  # replaces `settings` only, never `unprunedSettings`).
  xmlAssertions =
    { id, entry, ... }:
    map
      (field: {
        assertion =
          entry.binary
          || (field == "settings" && entry.source != null)
          || !(hasXmlIllegalChar (entry.${field} or { }));
        message = ''
          ${id} has `${field}` holding a
          character an XML plist cannot carry (a C0 control other than tab,
          newline or carriage return -- e.g. the ESC 0x1B separators in
          `NSUserKeyEquivalents` -- or U+FFFE or U+FFFF), but `binary` is false,
          so its DESIRED would be generated as XML and the reconcile would
          refuse the write. Set `binary = true` on this entry.
        '';
      })
      [
        "settings"
        "unprunedSettings"
      ];

  # A format record whose graft passes no `--decode` or `--encode`, with no file
  # to decode or encode, refuses a `decodePhase` or `encodePhase` in the entry's
  # `reconciler`.
  noDecodeEncodeAssertions =
    what:
    { id, reconciler, ... }:
    [
      {
        assertion = reconciler.decodePhase or "" == "" && reconciler.encodePhase or "" == "";
        message = ''
          ${id} sets `decodePhase` or `encodePhase`
          in its `reconciler`, but a ${what} entry's graft passes no programs:
          it has no file to decode or encode. Unset them.
        '';
      }
    ];

  shared = {
    inherit
      lib
      pkgs
      reconciler
      entryOptionsModule
      heldFlags
      byteAttributes
      fileOptionsModule
      followSymlinksArgs
      xmlAssertions
      noDecodeEncodeAssertions
      ;
  };
in
{
  formats = {
    json = import ./json.nix shared;
    yaml = import ./yaml.nix shared;
    toml = import ./toml.nix shared;
    plist = import ./plist.nix shared;
  };

  directoryFormat = import ./directory.nix shared;

  inherit mkDesired;
}
