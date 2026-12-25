# Adapted from thanegill/nixos-config's lib/tests/doc-examples-eval.nix at 4071ee94: lib/ here is
# not an overlay, so ./extended-lib.nix puts it into nixpkgs' `lib`.
#
# Evaluate the doc-example pairs ./doc-examples.nix extracts, as `lib.runTests`
# cases. Run by the `lib-tests` build with `nix-instantiate --eval
# --read-write-mode` against a store under the build directory, since each
# snippet is a `builtins.toFile` the eval must be able to write.
#
# `lib` is nixpkgs' lib/ alone, extended with this repo's lib/, not the
# nixpkgs flake's lib: it has no `lib.nixos*`, flake version info,
# `lib.maintainers` or `lib.teams`, and the builtins are those of the pinned
# `pkgs.nix`, run impure.
#
# `groupsFile` is JSON: `{ <group> = { pairs = { <case name> = { expr; expected; }; };
# failures = [ <case name> ... ]; }; }`, where `failures` lists, sorted, the
# cases the group expects to fail (empty for lib/'s own examples, a deliberate
# mismatch for a fixture). Evaluates to `true`, or throws naming every group
# whose failures differ.
{
  nixpkgsLib,
  localLib,
  groupsFile,
}:
let
  lib = import (localLib + "/tests/extended-lib.nix") (import nixpkgsLib);

  evalSnippet =
    name: text: import (builtins.toFile "${lib.strings.sanitizeDerivationName name}.nix" text);

  # An expression is evaluated with `lib` in scope (`with lib;`), as nixpkgs'
  # examples assume; an expected value without it, so it cannot call the
  # function under test.
  casesOf = lib.mapAttrs (
    caseName: pair:
    let
      name = lib.removePrefix "testDocExample " caseName;
    in
    {
      expr = builtins.addErrorContext "while evaluating the expression of doc example ${name}" (
        evalSnippet "${name}-expr" "lib: with lib; (\n${pair.expr}\n)" lib
      );
      expected = builtins.addErrorContext "while evaluating the expected value of doc example ${name}" (
        evalSnippet "${name}-expected" "(\n${pair.expected}\n)"
      );
    }
  );

  groups = builtins.fromJSON (builtins.readFile groupsFile);

  mismatched = lib.filterAttrs (
    _: group: map (failure: failure.name) group.actual != group.failures
  ) (lib.mapAttrs (_: group: group // { actual = lib.runTests (casesOf group.pairs); }) groups);
in
if mismatched == { } then
  true
else
  throw (
    lib.concatStrings (
      lib.mapAttrsToList (group: result: ''

        doc examples (${group}): expected ${
          if result.failures == [ ] then
            "every case to pass"
          else
            "exactly these to fail: ${lib.concatStringsSep ", " result.failures}"
        }, got ${toString (lib.length result.actual)} failing case(s):
        ${lib.generators.toPretty { } result.actual}
      '') mismatched
    )
  )
