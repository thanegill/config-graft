# The yaml format record (`default.nix`).
{
  reconciler,
  byteAttributes,
  fileOptionsModule,
  keepAssertions,
  ...
}:
let
  record = {
    name = "yaml";
    generator = "yaml_1_2";
    fileExtension = "yaml";
    emptyDocument = "{}\n";
    optionName = "managedYaml";
    pathSeparator = ".";
    settingsExample = {
      theme = "dark";
      plugins = [ "git" ];
    };
    builder = reconciler.mkFileReconciler;
    attributes = byteAttributes record;
    assertions = keepAssertions record;
    optionsModule = fileOptionsModule "managedYaml";
    generatorSettings = settings: settings;
    postProcessDesired = { generated, ... }: generated;
  };
in
record
