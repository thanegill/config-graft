# Generic string helpers, by kind as nixpkgs' `lib` is, for the reconciler and
# the modules alike.
{ lib }:
{
  # `string` with its first character upper-cased and the rest left as it is
  # (`checkTarget` -> `CheckTarget`), as stdenv names a phase's hooks.
  # nixpkgs' `lib.toSentenceCase` lower-cases the rest, and `lib.toCamelCase`
  # splits on separators, so neither keeps an inner capital.
  capitalize = string: lib.toUpper (builtins.substring 0 1 string) + builtins.substring 1 (-1) string;

  # Whether any string in `value` -- keys included -- holds a character an XML
  # plist cannot carry. Tested on the JSON rendering, where exactly those
  # characters survive as an escape: `builtins.toJSON` writes the C0 controls as
  # `\uXXXX`, `\b` or `\f`, and the three XML keeps (tab, newline, carriage return)
  # as `\t`/`\n`/`\r`. `\r` is off the list because the writer emits a CR as the
  # character reference `&#13;`. Escaped backslashes are dropped first, so a value
  # holding the literal text `\u001b` is not mistaken for a control byte. Neither
  # Nix nor nixpkgs' `lib.strings` has a character-class test (`builtins.match`
  # takes no `\x` escape), hence the substring test.
  hasXmlIllegalChar =
    value:
    let
      escapes = builtins.replaceStrings [ "\\\\" ] [ "" ] (builtins.toJSON value);
    in
    lib.any (needle: lib.hasInfix needle escapes) [
      "\\u00"
      "\\b"
      "\\f"
      # The two non-characters the writer also refuses. `builtins.toJSON` emits
      # these raw rather than as an escape, so they are matched as themselves.
      (builtins.fromJSON ''"\uFFFE"'')
      (builtins.fromJSON ''"\uFFFF"'')
    ];
}
