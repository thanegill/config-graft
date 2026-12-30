# The xml format record (`default.nix`). `../xml.nix` holds what an entry's
# `settings` mean to config-graft, which its guards and its DESIRED read.
{
  lib,
  pkgs,
  reconciler,
  entryOptionsModule,
  byteAttributes,
  followSymlinksArgs,
  keptSettings,
  keepAssertions,
  ...
}:
let
  inherit (import ../xml.nix)
    xmlShape
    xmlListPaths
    xmlAttributeValues
    isListablePath
    doctypeKey
    ;

  # `pkgs.formats.xml` writes these rather than failing, as a Python repr or as
  # mixed content config-graft refuses at activation.
  shapeAssertions =
    { id, entry, ... }:
    let
      describe =
        finding:
        "settings.${lib.showAttrPath finding.path}: ${
          {
            list = "a list whose path holds an empty name or a `/`, which `--list` cannot name";
            nested = "a list directly inside a list";
            markup = "a list or an attribute set as an attribute's value or as `#text`";
            undeclare = "a namespace prefix that is null or empty, which XML 1.0 cannot undeclare";
            mixed = "text beside child elements (mixed content), which config-graft refuses";
            doctype = "a document type that is not a string, or holds an internal subset (`[`), which config-graft refuses";
            return = "a carriage return, which `pkgs.formats.xml` writes as itself and XML reads as a line feed (in an attribute, a space), so the file would never hold it";
          }
          .${finding.kind}
        }";
      unwritable = lib.unique (
        map describe (
          builtins.filter (finding: finding.kind != "list" || !(isListablePath lib finding.path)) (
            xmlShape lib (keptSettings entry).desired
          )
        )
      );
    in
    [
      {
        assertion = unwritable == [ ];
        message = ''
          ${id} has `settings` that config-graft cannot take as generated:
          ${lib.concatMapStringsSep "\n" (problem: "  - ${problem}") unwritable}
        '';
      }
    ];

  # A document's root elements: one, unless the settings are wrong.
  rootsOf =
    settings:
    lib.optionals (builtins.isAttrs settings) (
      builtins.filter (name: !(lib.hasPrefix "#" name) && name != doctypeKey) (
        builtins.attrNames settings
      )
    );

  # What `_keep` means only in XML: a document needs a root element once the marked
  # keys are taken out, from DESIRED or from the next BASE; and `--keep` names a key
  # as config-graft reads it, where xmltodict's mapping spells two of them otherwise.
  xmlKeepAssertions =
    { id, entry, ... }:
    let
      kept = keptSettings entry;
      rootless = tree: builtins.isAttrs tree && tree != { } && rootsOf tree == [ ];
      misspelt = lib.concatMap (
        path:
        let
          key = lib.last path;
          element = lib.init path;
          pathOf = names: "`${lib.concatStringsSep "/" names}`";
        in
        if key == "#text" && builtins.attrNames (lib.attrByPath element { } entry.settings) == [ key ] then
          [ "${pathOf path}: mark the element, ${pathOf element}, whose value its text is" ]
        else if element != [ ] && lib.last element == "@xmlns" && key != "" then
          [ "${pathOf path}: mark `\"@xmlns:${key}\"` beside `\"@xmlns\"` instead" ]
        else
          [ ]
      ) kept.released;
    in
    [
      {
        assertion = !(rootless kept.desired || rootless kept.base);
        message = ''
          ${id} has `settings` with no root element once the keys marked
          `_keep` are set aside, and an XML document needs one. Mark what
          stands beside the root element, such as `"!DOCTYPE"`, `_keep` too.
        '';
      }
      {
        assertion = misspelt == [ ];
        message = ''
          ${id} hands a key to the app (`{ _keep = true; }`) that config-graft
          reads under another name:
          ${lib.concatMapStringsSep "\n" (problem: "- ${problem}") misspelt}
        '';
      }
    ];

  # config-graft trims each name, refuses an empty one, and ignores the root
  # alone or a path from another root, but only at activation.
  listsAssertions =
    { id, entry, ... }:
    let
      roots = rootsOf entry.settings;
      unlistable = builtins.filter (
        path:
        let
          names = lib.splitString "/" path;
        in
        builtins.length names < 2
        || lib.any (name: builtins.match "[[:space:]]*" name != null) names
        || (roots != [ ] && !(lib.elem (lib.trim (builtins.head names)) roots))
      ) entry.lists;
    in
    [
      {
        assertion = unlistable == [ ];
        message = ''
          ${id}.lists has ${
            lib.concatMapStringsSep ", " (path: "`${path}`") unlistable
          }: a path names an element below the root element, starting with the
          root element's name${
            lib.optionalString (roots != [ ]) " (${lib.concatMapStringsSep ", " (root: "`${root}`") roots})"
          } and joining names with `/`, none of them empty.
        '';
      }
    ];

  record = {
    name = "xml";
    generator = "xml";
    fileExtension = "xml";
    emptyDocument = "";
    optionName = "managedXml";
    pathSeparator = "/";
    settingsExample = {
      configuration = {
        gui."@enabled" = true;
        options.minHomeDiskFree = {
          "@unit" = "%";
          "#text" = 1;
        };
        options.listenAddress = [ "default" ];
      };
    };
    settingsNote = ''

      The document is `{ root = ...; }`, with its document type, if any,
      beside the root as `"!DOCTYPE" = "name SYSTEM \"sys\""`; it may not
      hold an internal subset. Below the root, a `@name` key is an
      attribute, `#text` is the text of an element that also has
      attributes, and a list repeats its element. `null` writes an empty
      element. Each list below the root element is passed as `--list`, so
      it stays a list in the merge even while it holds one item, and the
      app's own elements beside it are kept. An attribute's bool is
      written `true`/`false` and its `null` as empty, as element text is,
      where `pkgs.formats.xml` alone would write `True`, `False` and
      `None`. Evaluation fails on what config-graft cannot take as
      generated: a list directly inside a list; a list or attribute set
      as an attribute's value or as `#text`, except `@xmlns` holding an
      attribute set of namespace prefixes; a namespace prefix that is null
      or empty; a list whose path holds an empty name or a `/`; and
      `#text` beside child elements (mixed content, which config-graft
      refuses) unless it is only whitespace.
    '';
    quotesKeys = false;
    mergeKeysNote = " The path starts at the root element, and a field ends in a child element's name, an `@attribute` (`configuration/folder=@id`) or `#text`.";
    builder = reconciler.mkFileReconciler;
    attributes = byteAttributes record;
    assertions =
      context:
      keepAssertions record context
      ++ xmlKeepAssertions context
      ++ shapeAssertions context
      ++ listsAssertions context;

    # `lists`, whose flags pass the lists of `settings` too.
    optionsModule =
      { parent, ... }:
      entryOptionsModule parent "managedXml" (
        { config, ... }: {
          options.lists = lib.mkOption {
            type = lib.types.listOf lib.types.nonEmptyStr;
            default = [ ];
            example = [ "configuration/folder" ];
            description = ''
              Elements to treat as a list in every input, each passed as
              `--list`, so a list holding one item keeps the app's own elements
              beside it rather than being merged into one of them. A path starts
              at the root element and joins element names with `/`, a list item
              adding no segment (`configuration/folder/device`). Every Nix list
              in {option}`settings` is passed already, so this is for a
              {option}`source` entry, or for an element {option}`settings` holds
              once that the app may repeat; the two add up. Evaluation fails on a
              path that is the root element alone, holds an empty name, or starts
              at another root than {option}`settings` declares.
            '';
          };

          config.args =
            followSymlinksArgs config
            ++ map (path: "--list=${path}") (
              lib.unique (xmlListPaths lib (keptSettings config).desired ++ config.lists)
            );
        }
      );

    # An attribute's bool and null as element text has them, and no document type,
    # which `postProcessDesired` writes.
    generatorSettings = settings: xmlAttributeValues lib (removeAttrs settings [ doctypeKey ]);

    # The document type must come after the XML declaration, if there is one,
    # and before the root element. `settings` that only hand keys to the app hold no
    # root element, which the generator refuses.
    postProcessDesired =
      {
        storeName,
        entry,
        generated,
      }:
      if entry.settings == { } then
        pkgs.writeText storeName record.emptyDocument
      else if entry.settings ? ${doctypeKey} then
        pkgs.runCommand storeName { doctype = entry.settings.${doctypeKey}; } ''
          awk 'NR == 1 && /^<\?xml[ \t?]/ { print; print "<!DOCTYPE " ENVIRON["doctype"] ">"; next }
            NR == 1 { print "<!DOCTYPE " ENVIRON["doctype"] ">" }
            { print }' ${generated} > $out
        ''
      else
        generated;
  };
in
record
