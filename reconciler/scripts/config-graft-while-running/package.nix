{
  writeShellspecApplication,
  coreutils,
  gnused,
  runSpecs ? true,
}:

writeShellspecApplication {
  name = "config-graft-while-running";
  src = ./.;
  inherit runSpecs;
  specHelpers = [ ../spec_helper.sh ];
  coverageFloor = 100;

  runtimeInputs = [
    coreutils
    gnused
  ];

  meta.description = "An entry's whileRunning guards: skip while a process runs, quit and relaunch apps";
}
