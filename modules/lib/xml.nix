# What an XML entry's `settings` mean to config-graft, in xmltodict's mapping
# (which `pkgs.formats.xml` writes): a `@name` key is an attribute, `#text` the
# text beside them, any other `#` key (`#comment`) is not an element, and a list
# repeats its element. From it come the entry's `--list` paths (`xmlListPaths`),
# the `settings` its generator is handed (`xmlAttributeValues`), and the settings
# config-graft cannot take as generated (`xmlShape`), which its format record
# (`formats/xml.nix`) refuses.
let
  # The document type sits beside the root element, as `name`, `name SYSTEM "sys"`
  # or `name PUBLIC "pub" "sys"`. xmltodict would take it for a second root, so
  # the generator is handed the document without it, and the format record's
  # `postProcessDesired` writes it into the generated text.
  doctypeKey = "!DOCTYPE";

  # One record per finding, `path` being the attribute path from `settings` with
  # list items adding no segment:
  # - `list`: a non-empty list below the root element. An empty one writes no
  #   element, and the root is never a list, so neither is passed as `--list`.
  # - `nested`: a list directly inside a list.
  # - `markup`: under `@name` or `#text`, a list or an attrset, except `@xmlns`
  #   holding an attrset of scalars (its namespace prefixes).
  # - `undeclare`: an `@xmlns` prefix that is null or empty, which XML 1.0 (the
  #   version xmltodict declares) cannot undeclare and config-graft refuses. The
  #   default namespace (the empty prefix) may be empty.
  # - `mixed`: an element's `#text` beside a child element, which config-graft
  #   refuses unless the text is only XML whitespace, which it reads as layout. An
  #   empty list writes no child.
  # - `doctype`: a document type (`doctypeKey`) that is not a string, or that holds
  #   an internal subset (`[`), which config-graft refuses.
  # - `return`: a carriage return in text or an attribute's value, which xmltodict
  #   writes as itself and XML then reads as a line feed (in an attribute, as a
  #   space), so the file never holds what `settings` says.
  # xmltodict writes `nested` and `markup` as a Python repr (`<a>[1, 2]</a>`). A
  # store path or derivation is a leaf: walking a derivation's attributes would
  # not end.
  xmlShape =
    lib: settings:
    let
      isLeaf = value: !(builtins.isAttrs value) || lib.isStringLike value;
      isScalar = value: !(builtins.isList value) && isLeaf value;
      isNotElement = name: lib.hasPrefix "@" name || lib.hasPrefix "#" name;
      isText =
        value: value != null && !(builtins.isString value && builtins.match "[ \t\r\n]*" value != null);
      hasChildElement =
        value: lib.any (name: !(isNotElement name) && value.${name} != [ ]) (builtins.attrNames value);
      element =
        path: value:
        if builtins.isList value then
          lib.optional (value != [ ] && builtins.length path > 1) {
            kind = "list";
            inherit path;
          }
          ++ lib.concatMap (
            item:
            if builtins.isList item then
              [
                {
                  kind = "nested";
                  inherit path;
                }
              ]
            else
              content path item
          ) value
        else
          content path value;
      hasReturn = value: builtins.isString value && lib.hasInfix "\r" value;
      content =
        path: value:
        lib.optional (hasReturn value) {
          kind = "return";
          inherit path;
        }
        ++ lib.optionals (!isLeaf value) (
          lib.optional
            (value ? "#text" && isScalar value."#text" && isText value."#text" && hasChildElement value)
            {
              kind = "mixed";
              path = path ++ [ "#text" ];
            }
          ++ lib.concatLists (
            lib.mapAttrsToList (
              name: child:
              if !(isNotElement name) then
                element (path ++ [ name ]) child
              else
                lib.optional ((lib.hasPrefix "@" name || name == "#text") && hasReturn child) {
                  kind = "return";
                  path = path ++ [ name ];
                }
                ++
                  lib.optional
                    (
                      (lib.hasPrefix "@" name || name == "#text")
                      && !(isScalar child)
                      && !(name == "@xmlns" && builtins.isAttrs child && lib.all isScalar (builtins.attrValues child))
                    )
                    {
                      kind = "markup";
                      path = path ++ [ name ];
                    }
                ++ lib.optionals (name == "@xmlns" && !(isLeaf child)) (
                  map
                    (prefix: {
                      kind = "undeclare";
                      path = path ++ [
                        name
                        prefix
                      ];
                    })
                    (
                      builtins.filter (prefix: prefix != "" && (child.${prefix} == null || child.${prefix} == "")) (
                        builtins.attrNames child
                      )
                    )
                )
            ) value
          )
        );
    in
    lib.optional
      (
        !(isLeaf settings)
        && settings ? ${doctypeKey}
        && !(builtins.isString settings.${doctypeKey} && !(lib.hasInfix "[" settings.${doctypeKey}))
      )
      {
        kind = "doctype";
        path = [ doctypeKey ];
      }
    ++ content [ ] settings;

  # Whether `--list` can name `path`: it splits on `/`, refusing an empty name.
  isListablePath = lib: builtins.all (name: name != "" && !(lib.hasInfix "/" name));
in
{
  inherit
    xmlShape
    isListablePath
    doctypeKey
    ;

  # The `--list` paths of an XML entry's `settings`: every Nix list below the root
  # element, joined with `/` from the root element's name, so it is a list in the
  # merge even where each input holds it once.
  xmlListPaths =
    lib: settings:
    lib.unique (
      map (finding: lib.concatStringsSep "/" finding.path) (
        builtins.filter (finding: finding.kind == "list" && isListablePath lib finding.path) (
          xmlShape lib settings
        )
      )
    );

  # `settings` with each attribute's bool written `true`/`false` and its null empty,
  # as element text already is: `pkgs.formats.xml` writes an attribute through
  # Python's `str`, so `"@enabled" = true` would become `enabled="True"`, and each
  # `@xmlns` prefix is an attribute too. `#text` gets the same, since xmltodict
  # writes a null there as `None`.
  xmlAttributeValues =
    lib:
    let
      asText =
        value:
        if builtins.isBool value then
          lib.boolToString value
        else if value == null then
          ""
        else
          value;
      normalize =
        value:
        if builtins.isList value then
          map normalize value
        else if !(builtins.isAttrs value) then
          value
        else
          lib.mapAttrs (
            name: child:
            if !(lib.hasPrefix "@" name || name == "#text") then
              normalize child
            else if name == "@xmlns" && builtins.isAttrs child && !(lib.isStringLike child) then
              builtins.mapAttrs (_: asText) child
            else
              asText child
          ) value;
    in
    normalize;
}
