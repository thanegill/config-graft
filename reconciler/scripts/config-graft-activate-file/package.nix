{
  writeShellspecApplication,
  coreutils,
  runSpecs ? true,
}:

writeShellspecApplication {
  name = "config-graft-activate-file";
  src = ./.;
  inherit runSpecs;
  specHelpers = [ ../spec_helper.sh ];
  coverageFloor = 100;

  runtimeInputs = [ coreutils ];

  meta.description = "One byte-format file entry's graft, with its unpruned keys and start-path leftovers";
}
