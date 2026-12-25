{ lib }:
{
  strings = {
    /**
      `string` with its first character upper-cased and the rest left as it is,
      as stdenv names a phase's hooks.

      nixpkgs' `lib.toSentenceCase` lower-cases the rest, and `lib.toCamelCase`
      splits on separators, so neither keeps an inner capital.

      # Type

      ```
      capitalize :: String -> String
      ```

      # Examples
      :::{.example}
      ## `lib.strings.capitalize` usage example

      ```nix
      strings.capitalize "graft"
      => "Graft"

      strings.capitalize "checkTarget"
      => "CheckTarget"
      ```

      :::
    */
    capitalize = string: lib.toUpper (builtins.substring 0 1 string) + builtins.substring 1 (-1) string;

    /**
      Whether any string in `value`, keys included, holds a character an XML
      plist cannot carry: a C0 control other than tab, newline and carriage
      return, U+FFFE or U+FFFF. A carriage return passes because the plist
      writer emits it as the character reference `&#13;`.

      Tested on the JSON rendering, where exactly those characters survive as an
      escape: `builtins.toJSON` writes the C0 controls as `\uXXXX`, `\b` or `\f`,
      and the three XML keeps as `\t`, `\n` and `\r`. Neither Nix nor nixpkgs'
      `lib.strings` has a character-class test (`builtins.match` takes no `\x`
      escape), hence the substring test.

      # Type

      ```
      hasXmlIllegalChar :: Any -> Bool
      ```

      # Examples
      :::{.example}
      ## `lib.strings.hasXmlIllegalChar` usage example

      ```nix
      strings.hasXmlIllegalChar { title = "two\nlines"; }
      => false

      # An ESC, which Nix can only write through JSON:
      strings.hasXmlIllegalChar { title = builtins.fromJSON ''"\u001b[1m"''; }
      => true

      # The six characters of the escape, not the byte:
      strings.hasXmlIllegalChar ''\u001b''
      => false
      ```

      :::
    */
    hasXmlIllegalChar =
      value:
      let
        # Escaped backslashes go first, so the literal text of an escape in a
        # value is not mistaken for one.
        escapes = builtins.replaceStrings [ "\\\\" ] [ "" ] (builtins.toJSON value);
      in
      lib.any (needle: lib.hasInfix needle escapes) [
        "\\u00"
        "\\b"
        "\\f"
        # `builtins.toJSON` emits these two raw, so they are matched as themselves.
        (builtins.fromJSON ''"\uFFFE"'')
        (builtins.fromJSON ''"\uFFFF"'')
      ];
  };
}
