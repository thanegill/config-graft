# Helpers no nixpkgs function covers, for the reconciler and the modules alike,
# by category as nixpkgs' `lib` lays its own out: `{ strings; lists; attrsets; }`,
# one file each. An attribute set of its own rather than an overlay for
# `lib.extend`: a consumer's `lib` reaches the modules as it is, and nothing
# here overrides a nixpkgs function.
{ lib }:
import ./strings.nix { inherit lib; }
// import ./lists.nix { inherit lib; }
// import ./attrsets.nix { inherit lib; }
