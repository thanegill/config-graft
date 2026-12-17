{
  writeShellspecApplication,
  coreutils,
  runSpecs ? true,
}:

writeShellspecApplication {
  name = "config-graft-activate-cfprefsd";
  src = ./.;
  inherit runSpecs;
  specHelpers = [ ../spec_helper.sh ];
  coverageFloor = 100;

  runtimeInputs = [ coreutils ];

  meta.description = "A cfprefsdDomain entry's round trip: export the domain, graft into it, import it";
}
