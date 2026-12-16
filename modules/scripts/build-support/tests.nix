# `checks.<system>.shellspec-builder`: what `writeShellspecApplication` promises,
# shown on a stand-in script (`fixture/`). A passing suite builds, on a Linux
# build under kcov's full-coverage floor; a failing one fails the build; and
# `runSpecs = false`, as the modules build their scripts, builds the same failing
# one without running it, keeping the tools its postInstall needs.
{ pkgs }:
let
  inherit (import ../. { inherit pkgs; }) writeShellspecApplication;

  fixture =
    overrides:
    writeShellspecApplication (
      {
        name = "shellspec-fixture";
        src = ./fixture;
        specHelpers = [ ../spec_helper.sh ];
        coverageFloor = 100;
      }
      // overrides
    );

  # Its postInstall needs a tool from `nativeBuildInputs`, which a build without
  # the suite must keep.
  failing =
    runSpecs:
    fixture {
      spec = ./fixture/failing_spec.sh;
      specHelpers = [ ];
      coverageFloor = null;
      nativeBuildInputs = [ pkgs.jq ];
      postInstall = "jq -n 1 > /dev/null";
      inherit runSpecs;
    };
in
pkgs.runCommand "config-graft-shellspec-builder"
  {
    passing = fixture { };
    failingFails = pkgs.testers.testBuildFailure (failing true);
    unchecked = failing false;
  }
  ''
    for line in '1 example, 1 failure' 'got: "hello world"'; do
      grep -qF "$line" "$failingFails/testBuildFailure.log" \
        || { echo "the failing suite did not fail on its assertion"; cat "$failingFails/testBuildFailure.log"; exit 1; }
    done
    [ "$("$unchecked/bin/shellspec-fixture" world)" = 'hello world' ]
    echo "shellspec builder ok" > $out
  ''
