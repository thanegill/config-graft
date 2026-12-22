# `checks.<system>.lib-tests`: the tests of lib/, in the layout of
# thanegill/nixos-config's lib/tests/ (adapted at 4071ee94, with the
# doc-examples files).
#
# The `{ expr; expected; }` cases of each category's file, and the example
# extractor's own (./doc-examples-parser.nix), run with nixpkgs' `lib.runTests`
# at eval time, so `nix flake check --no-build` runs them. The examples in lib/'s
# doc comments (./doc-examples.nix) are extracted then too, so a malformed one
# throws, but evaluating them needs a writable store: the derivation does that,
# as nixpkgs' lib/tests/test-with-nix.nix does, against a store under the build
# directory, so only a build catches a wrong `=> expected`. `runCommandLocal`,
# so it needs no remote builder.
{ pkgs, lib }:
let
  docExamples = import ./doc-examples.nix lib;
  docExamplesParser = import ./doc-examples-parser.nix lib;
  extendedLib = import ./extended-lib.nix lib;

  failures = lib.runTests (
    import ./strings.nix extendedLib
    // import ./lists.nix extendedLib
    // import ./attrsets.nix extendedLib
    // docExamplesParser.cases
  );

  libDocExamples = docExamples.pairsFromDirectory ../.;

  docExampleGroups = {
    lib = {
      pairs =
        if libDocExamples == { } then
          throw "lib-tests: found no doc-comment examples in lib/, so the doc-example check would pass vacuously."
        else
          libDocExamples;
      failures = [ ];
    };
  }
  // lib.mapAttrs' (name: lib.nameValuePair "parser fixture ${name}") docExamplesParser.evaluated;
in
if failures == [ ] then
  pkgs.runCommandLocal "lib-tests"
    {
      nativeBuildInputs = [ pkgs.nix ];
      docExampleGroups = builtins.toJSON docExampleGroups;
      passAsFile = [ "docExampleGroups" ];
    }
    ''
      export HOME=$PWD/home NIX_CONF_DIR=$PWD/etc NIX_USER_CONF_FILES=$PWD/etc/nix.conf NIX_STATE_DIR=$PWD/var/nix
      mkdir -p "$HOME" "$NIX_CONF_DIR"
      nix-instantiate --store "$PWD/chroot" --eval --strict --read-write-mode --show-trace \
        --arg nixpkgsLib ${pkgs.path + "/lib"} \
        --arg localLib ${../.} \
        --argstr groupsFile "$docExampleGroupsPath" \
        ${./doc-examples-eval.nix}
      touch $out
    ''
else
  throw ''
    lib-tests: ${toString (builtins.length failures)} failing case(s):
    ${lib.generators.toPretty { } failures}''
