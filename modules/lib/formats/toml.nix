# The toml format record (`default.nix`).
{
  reconciler,
  byteAttributes,
  fileOptionsModule,
  keepAssertions,
  ...
}:
let
  record = {
    name = "toml";
    generator = "toml";
    fileExtension = "toml";
    emptyDocument = "";
    optionName = "managedToml";
    pathSeparator = ".";
    settingsExample = {
      theme = "dark";
      editor.font_size = 14;
    };
    builder = reconciler.mkFileReconciler;
    attributes = byteAttributes record;
    assertions = keepAssertions record;
    optionsModule = fileOptionsModule "managedToml";
    generatorSettings = settings: settings;
    postProcessDesired = { generated, ... }: generated;
  };
in
record
