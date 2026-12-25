# Edge cases of lib/attrsets.nix, as `lib.runTests` cases; its doc examples run
# beside them (./default.nix).
lib:
let
  inherit (lib.attrsets) splitKept;

  kept = value: {
    _keep = true;
    inherit value;
  };
  handedOver = {
    _keep = true;
  };

  refusals = settings: map (refusal: refusal.reason) (splitKept settings).refused;
in
{
  # `null`, an empty set, a list and a set holding `value` are values as ever.
  testSplitKeptWithoutMarkers = {
    expr = splitKept {
      a = null;
      b = { };
      c = [
        1
        { d = { }; }
      ];
      e.value = 1;
    };
    expected = {
      desired = {
        a = null;
        b = { };
        c = [
          1
          { d = { }; }
        ];
        e.value = 1;
      };
      base = {
        a = null;
        b = { };
        c = [
          1
          { d = { }; }
        ];
        e.value = 1;
      };
      released = [ ];
      refused = [ ];
    };
  };
  testSplitKeptEmpty = {
    expr = splitKept { };
    expected = {
      desired = { };
      base = { };
      released = [ ];
      refused = [ ];
    };
  };
  # A marker with a null value sets null; one without a value sets nothing.
  testSplitKeptNullIsAValue = {
    expr = splitKept {
      a = kept null;
      b = kept { };
      c = handedOver;
    };
    expected = {
      desired = {
        a = null;
        b = { };
      };
      base = { };
      released = [ [ "c" ] ];
      refused = [ ];
    };
  };
  # A parent whose children are all left out goes with them, up to the root, and
  # one written empty stays.
  testSplitKeptEmptiedParents = {
    expr = splitKept {
      all.kept = {
        x = kept 1;
        y = kept 2;
      };
      all.released.z = handedOver;
      written = { };
    };
    expected = {
      desired = {
        all.kept = {
          x = 1;
          y = 2;
        };
        written = { };
      };
      base.written = { };
      released = [
        [
          "all"
          "released"
          "z"
        ]
      ];
      refused = [ ];
    };
  };
  testSplitKeptNothingLeft = {
    expr = splitKept { a.b = handedOver; };
    expected = {
      desired = { };
      base = { };
      released = [
        [
          "a"
          "b"
        ]
      ];
      refused = [ ];
    };
  };
  # A derivation is a value, not a set to look inside.
  testSplitKeptDerivation = {
    expr =
      let
        drv = {
          type = "derivation";
          outPath = "/nix/store/x";
          passthru = throw "looked inside a derivation";
        };
      in
      (splitKept { a = drv; }).desired.a.outPath;
    expected = "/nix/store/x";
  };
  testSplitKeptRefusals = {
    expr = map refusals [
      {
        a = {
          _keep = false;
          value = 1;
        };
      }
      { a._keep = null; }
      {
        a = {
          _keep = true;
          value = 1;
          b = 2;
          c = 3;
        };
      }
      {
        a = {
          _keep = true;
          b = 2;
        };
      }
      { a = [ handedOver ]; }
      { a = [ [ { b = kept 1; } ] ]; }
      { a = kept { b = kept 1; }; }
      { a = kept [ (kept 1) ]; }
      (kept { a = 1; })
    ];
    expected = [
      [ "its `_keep` is not `true`" ]
      [ "its `_keep` is not `true`" ]
      [ "it holds `b`, `c` beside `_keep` and `value`" ]
      [ "it holds `b` beside `_keep` and `value`" ]
      [ "it is inside a list" ]
      [ "it is inside a list" ]
      [ "its `value` holds another marker" ]
      [ "its `value` holds another marker" ]
      [ "it marks the whole of the settings, not a key of them" ]
    ];
  };
}
