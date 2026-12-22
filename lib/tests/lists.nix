# Edge cases of lib/lists.nix, as `lib.runTests` cases; its doc examples run
# beside them (./default.nix).
lib:
let
  inherit (lib.lists) heldFlags;
in
{
  testHeldFlagsNothingRefused = {
    expr = heldFlags [ ] [ "--base" ];
    expected = [ ];
  };
  testHeldFlagsNoArgs = {
    expr = heldFlags [ "--base" ] [ ];
    expected = [ ];
  };
  # Reported once, in the order of `refused`, however often `args` holds one.
  testHeldFlagsOrderAndRepeats = {
    expr =
      heldFlags
        [
          "--base"
          "--check"
          "--diff"
        ]
        [
          "--check"
          "--base=a"
          "--base"
          "b"
        ];
    expected = [
      "--base"
      "--check"
    ];
  };
  testHeldFlagsEmptyValue = {
    expr = heldFlags [ "--base" ] [ "--base=" ];
    expected = [ "--base" ];
  };
  # Inside another argument's value, it is not the flag.
  testHeldFlagsInAValue = {
    expr = heldFlags [ "--base" ] [ "--merge-key=--base=x" ];
    expected = [ ];
  };
}
