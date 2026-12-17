{
  writeShellspecApplication,
  coreutils,
  findutils,
  runSpecs ? true,
}:

writeShellspecApplication {
  name = "config-graft-start-path-seed";
  src = ./.;
  inherit runSpecs;
  specHelpers = [ ../spec_helper.sh ];
  coverageFloor = 100;

  runtimeInputs = [
    coreutils
    findutils
  ];

  meta.description = "The seeds NixOS activation keeps for entries entering a unit's start path";
}
