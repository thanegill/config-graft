{
  writeShellspecApplication,
  coreutils,
  runSpecs ? true,
}:

writeShellspecApplication {
  name = "config-graft-base";
  src = ./.;
  inherit runSpecs;
  specHelpers = [ ../spec_helper.sh ];
  coverageFloor = 100;

  runtimeInputs = [ coreutils ];

  meta.description = "The links that hold each entry's BASE, what it last applied";
}
