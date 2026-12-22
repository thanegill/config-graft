# The xml format record (`default.nix`). `../xml.nix` holds what an entry's
# `settings` mean to config-graft, which its guards and its DESIRED read.
{
  lib,
  pkgs,
  reconciler,
  entryOptionsModule,
  byteAttributes,
  followSymlinksArgs,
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

  isNode = value: builtins.isAttrs value && !(lib.isStringLike value);

  # `pkgs.formats.xml` writes these rather than failing, as a Python repr or as
  # mixed content config-graft refuses at activation.
  shapeAssertions =
    { id, entry, ... }:
    map
      (
        field:
        let
          describe =
            finding:
            "${field}.${lib.showAttrPath finding.path}: ${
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
                xmlShape lib (entry.${field} or { })
              )
            )
          );
        in
        {
          assertion = unwritable == [ ];
          message = ''
            ${id} has `${field}` that config-graft cannot take as generated:
            ${lib.concatMapStringsSep "\n" (problem: "  - ${problem}") unwritable}
          '';
        }
      )
      [
        "settings"
        "unprunedSettings"
      ];

  # Each of the two grafts writes its own side of an element, so text in one
  # and child elements in the other undo each other at every activation, the
  # text's graft deleting the app's children each time.
  togetherAssertions =
    { id, entry, ... }:
    let
      tree = field: if builtins.isAttrs (entry.${field} or null) then entry.${field} else { };
      mixedIn =
        settings:
        map (finding: finding.path) (
          builtins.filter (finding: finding.kind == "mixed") (xmlShape lib settings)
        );
      alone = mixedIn (tree "settings") ++ mixedIn (tree "unprunedSettings");
      together = builtins.filter (path: !(lib.elem path alone)) (
        mixedIn (
          lib.recursiveUpdateUntil (
            _: a: b:
            !(isNode a && isNode b)
          ) (tree "settings") (tree "unprunedSettings")
        )
      );
    in
    [
      {
        assertion = together == [ ];
        message = ''
          ${id} sets ${
            lib.concatMapStringsSep ", " (path: "`${lib.showAttrPath (lib.init path)}`") together
          } with text in one of `settings` and `unprunedSettings` and child elements in
          the other. An element holds one or the other, so each graft would replace
          what the other wrote, deleting the app's child elements every time; set the
          element in one of them.
        '';
      }
    ];

  # config-graft trims each name, refuses an empty one, and ignores the root
  # alone or a path from another root, but only at activation.
  listsAssertions =
    { id, entry, ... }:
    let
      rootsOf =
        value:
        lib.optionals (isNode value) (
          builtins.filter (name: !(lib.hasPrefix "#" name) && name != doctypeKey) (builtins.attrNames value)
        );
      roots = lib.unique (rootsOf entry.settings ++ rootsOf (entry.unprunedSettings or { }));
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
    mergeKeysNote = " The path starts at the root element, and a field is a child element's name or an `@attribute` (`configuration/folder=@id`).";
    builder = reconciler.mkFileReconciler;
    attributes = byteAttributes record;
    assertions =
      context: shapeAssertions context ++ togetherAssertions context ++ listsAssertions context;

    # `lists`, whose flags pass the lists of `settings` and `unprunedSettings` too:
    # the two grafts take one flags list, and a one-item list either declares must
    # stay a list in both.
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
              at another root than {option}`settings` (or `unprunedSettings`)
              declares.
            '';
          };

          config.args =
            followSymlinksArgs config
            ++ map (path: "--list=${path}") (
              lib.unique (
                xmlListPaths lib config.settings
                ++ xmlListPaths lib (config.unprunedSettings or { })
                ++ config.lists
              )
            );
        }
      );

    # An attribute's bool and null as element text has them, and no document type,
    # which `postProcessDesired` writes.
    generatorSettings = settings: xmlAttributeValues lib (removeAttrs settings [ doctypeKey ]);

    # The document type must come after the XML declaration, if there is one,
    # and before the root element.
    postProcessDesired =
      {
        storeName,
        entry,
        generated,
      }:
      if entry.settings ? ${doctypeKey} then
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
