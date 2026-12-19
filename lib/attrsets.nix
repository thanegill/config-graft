# Generic attribute-set helpers, by kind as nixpkgs' `lib` is, for the
# reconciler and the modules alike.
{ lib }:
{
  # The key paths `a` and `b` both set, as dotted strings: a key whose value is an
  # attribute set in both is descended into, and any other key both hold is one
  # path (a NixOS unit entry's `settings` and `unprunedSettings` must have none).
  # nixpkgs' `lib.intersectAttrs` compares one level, and `lib.collect` and
  # `lib.mapAttrsRecursive` walk one set, so none finds the paths two share.
  overlappingKeys =
    a: b:
    let
      overlapsUnder =
        prefix: x: y:
        lib.concatMap (
          key:
          let
            path = prefix ++ [ key ];
          in
          if builtins.isAttrs x.${key} && builtins.isAttrs y.${key} then
            overlapsUnder path x.${key} y.${key}
          else
            [ (lib.concatStringsSep "." path) ]
        ) (builtins.attrNames (builtins.intersectAttrs x y));
    in
    if builtins.isAttrs a && builtins.isAttrs b then overlapsUnder [ ] a b else [ ];
}
