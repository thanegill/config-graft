# The plist format record, with its `cfprefsdDomain` record as `domain`
# (`default.nix`).
{
  lib,
  pkgs,
  reconciler,
  entryOptionsModule,
  heldFlags,
  byteAttributes,
  followSymlinksArgs,
  keepAssertions,
  xmlPlistAssertions,
  noDecodeEncodeAssertions,
  ...
}:
let
  record = {
    name = "plist";
    generator = "plist";
    fileExtension = "plist";
    emptyDocument = ''
      <?xml version="1.0" encoding="UTF-8"?>
      <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
      <plist version="1.0">
      <dict/>
      </plist>
    '';
    optionName = "managedPlist";
    pathSeparator = ":";
    settingsExample = {
      NSGlobalDomain.AppleShowAllExtensions = true;
      recentItems = [
        "a"
        "b"
      ];
    };
    builder = reconciler.mkFileReconciler;
    attributes = byteAttributes record;
    assertions = context: keepAssertions record context ++ xmlPlistAssertions context;

    # `cfprefsdDomain` and `binary`, and for a file, not a domain, the flags of
    # `binary` and `followSymlinks`: a domain's graft writes a scratch file it
    # exports and imports, always binary, and names it `--plist-format binary`
    # itself.
    optionsModule =
      { parent, cfprefsdDescription, ... }:
      entryOptionsModule parent "managedPlist" (
        { config, ... }:
        {
          options = {
            # `defaults`/`cfprefsd` are Darwin-only; the domain record guards a
            # Darwin host when this is set.
            cfprefsdDomain = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              example = "com.example.app";
              description = cfprefsdDescription + ''

                It passes {option}`mergeKeys` too, but not {option}`binary`'s and
                {option}`followSymlinks`' flags, since its merge writes a scratch
                file the module exports and imports as binary; `--plist-format` or
                `--follow-symlinks` in {option}`args` fails the build.
              '';
            };

            binary = lib.mkOption {
              type = lib.types.bool;
              default = config.cfprefsdDomain != null;
              defaultText = lib.literalExpression "config.cfprefsdDomain != null";
              description = ''
                Generate the plist DESIRED as a binary plist and force the write
                with `--plist-format binary`, so values XML cannot represent
                (characters XML 1.0 forbids, e.g. the ESC 0x1B separators in
                `NSUserKeyEquivalents`) round-trip. When generated from
                {option}`settings` this runs the entry's {option}`format` generator
                and converts its output with `pkgs.libplist` at build time, so a
                {option}`format` override still applies; with {option}`source` it
                only forces the binary write.

                A file entry rarely needs it: at `false` the DESIRED is XML but the
                *write* follows whatever encoding the target already has, so a
                binary target (which is what Darwin stores) stays binary and keeps
                its own dates and bytes intact. Set it when {option}`settings`
                themselves hold a character XML cannot carry, which an XML DESIRED
                could not express -- a build-time assertion says so.

                Defaults to `true` for a {option}`cfprefsdDomain` entry, whose whole
                export and import is binary anyway ({command}`defaults export` produces a
                binary plist and {command}`defaults import` reads one back), so
                nothing a domain holds is squeezed through XML. Setting it to
                `false` builds that entry's DESIRED as XML again, which is fine for
                ordinary values but cannot carry a character XML 1.0 forbids -- the
                write to cfprefsd stays binary either way, so `false` narrows what
                the DESIRED can express without widening anything.
              '';
            };
          };

          config.args = lib.mkIf (config.cfprefsdDomain == null) (
            lib.optionals config.binary [
              "--plist-format"
              "binary"
            ]
            ++ followSymlinksArgs config
          );
        }
      );

    generatorSettings = settings: settings;

    # A binary DESIRED runs the entry's own generator, then converts its output
    # with libplist's `plistutil`, so the entry's `format` override still
    # decides how `settings` is serialized. `-s` sorts keys for byte-stable
    # output; key order is irrelevant to reconcile. The intermediate is XML
    # holding raw bytes that XML 1.0 forbids (the ESC 0x1B separators in
    # `NSUserKeyEquivalents`), which `plistutil` accepts. It exists only inside
    # this build and is consumed immediately, so a stricter parser some day fails
    # the build loudly rather than corrupting a DESIRED at activation time.
    postProcessDesired =
      {
        storeName,
        entry,
        generated,
        ...
      }:
      if entry.binary then
        pkgs.runCommand storeName { nativeBuildInputs = [ pkgs.libplist ]; } ''
          ${lib.getExe pkgs.libplist} -f bin -s -i ${generated} -o $out
        ''
      else
        generated;

    # An entry with `cfprefsdDomain`: `cfprefsdDomain` drives Darwin-only
    # tooling, and its DESIRED is a plist's.
    domain = {
      inherit (record)
        name
        emptyDocument
        generatorSettings
        pathSeparator
        postProcessDesired
        ;
      builder = reconciler.mkCfprefsdReconciler;
      attributes =
        context:
        byteAttributes record.domain context
        // {
          inherit (context.entry) cfprefsdDomain;
        };
      assertions =
        ctx@{ id, entry, ... }:
        let
          fileFlags = heldFlags [
            "--plist-format"
            "--follow-symlinks"
          ] entry.args;
        in
        [
          {
            assertion = pkgs.stdenv.hostPlatform.isDarwin;
            message = ''
              ${id}.cfprefsdDomain is set,
              but cfprefsd and defaults exist only on Darwin (this configuration
              targets ${pkgs.stdenv.hostPlatform.system}). Unset it to edit the
              plist file in place instead.
            '';
          }
          {
            assertion = fileFlags == [ ];
            message = ''
              ${id}.args holds ${
                lib.concatMapStringsSep ", " (flag: "`${flag}`") fileFlags
              }, which describe a file, but a `cfprefsdDomain` entry's merge writes a
              scratch file it exports and imports as a binary plist. Remove it from
              `args`.
            '';
          }
        ]
        ++ record.assertions ctx
        ++ noDecodeEncodeAssertions "`cfprefsdDomain`" ctx;
    };
  };
in
record
