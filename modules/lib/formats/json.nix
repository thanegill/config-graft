# The json format record (`default.nix`).
{
  reconciler,
  byteAttributes,
  ...
}:
let
  record = {
    name = "json";
    generator = "json";
    fileExtension = "json";
    emptyDocument = "{}";
    optionName = "managedJson";
    pathSeparator = ".";
    settingsExample = {
      theme = "dark";
      editor.fontSize = 14;
    };
    builder = reconciler.mkFileReconciler;
    attributes = byteAttributes record;
    assertions = _: [ ];
    optionsModule = _: { };
    generatorSettings = settings: settings;
    postProcessDesired = { generated, ... }: generated;
  };
in
record
