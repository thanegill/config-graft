{ lib }:
let
  # A set to look inside, rather than a value of its own, as a derivation is.
  isPlainSet = value: builtins.isAttrs value && !(value ? outPath);

  isMarker = value: isPlainSet value && value ? _keep;

  # Whether `value` holds a marker anywhere, itself included.
  holdsMarker =
    value:
    if isPlainSet value then
      isMarker value || lib.any holdsMarker (builtins.attrValues value)
    else
      builtins.isList value && lib.any holdsMarker value;
in
{
  attrsets = {
    /**
      Take the `_keep` markers out of `settings`, a set of nested sets, into what
      a three-way merge that must never remove the marked keys needs.

      A marker stands where a key's value would: `{ _keep = true; value = X; }`
      sets the key to X, and `{ _keep = true; }` hands it to whoever else writes
      the file. The result holds:

      - `desired`: what to write, each marker replaced by its `value`, and a key
        whose marker has none left out;
      - `base`: what a later merge may remove, every marked key left out;
      - `released`: the path of each key left out of `desired`, a list of keys;
      - `refused`: each marker that cannot be used, as `{ path; reason; }`. One in
        a list is refused, since a list is merged by its elements' values, and
        so is one inside another.

      A set left with no key because all of its keys were left out is left out
      too, so handing over the last key of a set does not write an empty one. A
      set written as `{ }` stays.

      nixpkgs' `lib.filterAttrsRecursive` drops keys but unwraps none, and
      `lib.mapAttrsRecursiveCond` unwraps values but drops no key; neither
      reports where it did so.

      # Type

      ```
      splitKept :: AttrSet -> {
        desired :: AttrSet;
        base :: AttrSet;
        released :: [[String]];
        refused :: [{ path :: [String]; reason :: String; }];
      }
      ```

      # Examples
      :::{.example}
      ## `lib.attrsets.splitKept` usage example

      ```nix
      attrsets.splitKept {
        port = 8080;
        admin = { _keep = true; value = "owner"; };
        ui.theme = { _keep = true; };
      }
      => {
        desired = { port = 8080; admin = "owner"; };
        base = { port = 8080; };
        released = [ [ "ui" "theme" ] ];
        refused = [ ];
      }

      # A list cannot hold one:
      (attrsets.splitKept { users = [ { _keep = true; value = "a"; } ]; }).refused
      => [ { path = [ "users" ]; reason = "it is inside a list"; } ]
      ```

      :::
    */
    splitKept =
      settings:
      let
        # `desired` and `base` hold the value, or nothing for a key to leave out.
        walk =
          path: value:
          if isMarker value then
            let
              others = builtins.attrNames (
                removeAttrs value [
                  "_keep"
                  "value"
                ]
              );
              refuse = reason: { inherit path reason; };
            in
            {
              desired = lib.optional (value ? value) value.value;
              base = [ ];
              released = lib.optional (!(value ? value)) path;
              refused =
                lib.optional (path == [ ]) (refuse "it marks the whole of the settings, not a key of them")
                ++ lib.optional (value._keep != true) (refuse "its `_keep` is not `true`")
                ++ lib.optional (others != [ ]) (
                  refuse "it holds ${
                    lib.concatMapStringsSep ", " (name: "`${name}`") others
                  } beside `_keep` and `value`"
                )
                ++ lib.optional (holdsMarker (value.value or null)) (refuse "its `value` holds another marker");
            }
          else if isPlainSet value then
            let
              children = builtins.mapAttrs (key: walk (path ++ [ key ])) value;
              collect = field: lib.concatMap (child: child.${field}) (builtins.attrValues children);
              remaining =
                field:
                let
                  present = lib.filterAttrs (_: child: child.${field} != [ ]) children;
                in
                lib.optional (present != { } || value == { }) (
                  builtins.mapAttrs (_: child: builtins.head child.${field}) present
                );
            in
            {
              desired = remaining "desired";
              base = remaining "base";
              released = collect "released";
              refused = collect "refused";
            }
          else
            {
              desired = [ value ];
              base = [ value ];
              released = [ ];
              refused = lib.optional (builtins.isList value && holdsMarker value) {
                inherit path;
                reason = "it is inside a list";
              };
            };
        split = walk [ ] settings;
        orEmpty = found: if found == [ ] then { } else builtins.head found;
      in
      {
        desired = orEmpty split.desired;
        base = orEmpty split.base;
        inherit (split) released refused;
      };
  };
}
