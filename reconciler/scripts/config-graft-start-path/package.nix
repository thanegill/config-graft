{
  writeShellspecApplication,
  coreutils,
  runSpecs ? true,
}:

writeShellspecApplication {
  name = "config-graft-start-path";
  src = ./.;
  inherit runSpecs;
  specHelpers = [ ../spec_helper.sh ];
  coverageFloor = 100;

  runtimeInputs = [ coreutils ];

  meta.description = "A start-path entry's merge, run as an ExecStartPre of its systemd unit";
}
