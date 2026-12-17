{
  writeShellspecApplication,
  coreutils,
  diffutils,
  runSpecs ? true,
}:

writeShellspecApplication {
  name = "config-graft-phases";
  src = ./.;
  inherit runSpecs;
  specHelpers = [ ../spec_helper.sh ];
  coverageFloor = 100;

  runtimeInputs = [
    coreutils
    diffutils
  ];

  meta.description = "One graft of a file entry through its preGraft and postGraft hooks";
}
