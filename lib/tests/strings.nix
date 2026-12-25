# Edge cases of lib/strings.nix, as `lib.runTests` cases; its doc examples run
# beside them (./default.nix).
lib:
let
  inherit (lib.strings) capitalize hasXmlIllegalChar;

  character = escape: builtins.fromJSON ''"${escape}"'';
  illegal = escapes: map (escape: hasXmlIllegalChar "a${character escape}b") escapes;
in
{
  testCapitalizeEmpty = {
    expr = capitalize "";
    expected = "";
  };
  testCapitalizeOneCharacter = {
    expr = capitalize "a";
    expected = "A";
  };
  testCapitalizeAlreadyCapital = {
    expr = capitalize "ABc";
    expected = "ABc";
  };
  # No other word starts, and a first character with no upper case stays.
  testCapitalizeKeepsTheRest = {
    expr = map capitalize [
      "two words-here"
      "1st"
      "_x"
    ];
    expected = [
      "Two words-here"
      "1st"
      "_x"
    ];
  };

  testHasXmlIllegalCharControls = {
    expr = illegal [
      "\\u0001"
      "\\u0008"
      "\\u000b"
      "\\u000c"
      "\\u001f"
    ];
    expected = [
      true
      true
      true
      true
      true
    ];
  };
  testHasXmlIllegalCharNonCharacters = {
    expr = illegal [
      "\\ufffe"
      "\\uffff"
    ];
    expected = [
      true
      true
    ];
  };
  # U+FFFD and DEL are legal in XML 1.0, as is anything above.
  testHasXmlIllegalCharLegal = {
    expr = illegal [
      "\\t"
      "\\n"
      "\\r"
      "\\u007f"
      "\\u00e9"
      "\\ufffd"
      "\\ud83d\\ude00"
    ];
    expected = [
      false
      false
      false
      false
      false
      false
      false
    ];
  };
  testHasXmlIllegalCharInAKey = {
    expr = hasXmlIllegalChar { ${character "\\u001b"} = 1; };
    expected = true;
  };
  testHasXmlIllegalCharNested = {
    expr = hasXmlIllegalChar {
      list = [
        1
        { deep = character "\\u001b"; }
      ];
    };
    expected = true;
  };
  testHasXmlIllegalCharNoStrings = {
    expr = map hasXmlIllegalChar [
      null
      true
      1.5
      [ ]
      { }
    ];
    expected = [
      false
      false
      false
      false
      false
    ];
  };
  # The literal text of an escape, behind one and two backslashes, is not one;
  # a control after a backslash is.
  testHasXmlIllegalCharEscapedText = {
    expr = map hasXmlIllegalChar [
      ''\b''
      ''\\f''
      "\\${character "\\u001b"}"
    ];
    expected = [
      false
      false
      true
    ];
  };
}
