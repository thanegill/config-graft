# Per-format descriptors, keyed by the format name. The key is also the
# config-graft subcommand name. `settings` is serialized by the `pkgs.formats`
# generator named by `generator` (plist included, via `pkgs.formats.plist`).
# Consumers add the key back as `name`.
#
# YAML's is `yaml_1_2`, not `yaml`: config-graft reads YAML 1.2, and nixpkgs'
# `yaml` writes 1.1, which leaves strings such as `1e3` or `0o17` unquoted, so they
# would reach the target as numbers.
#
# `pathSeparator` joins a `mergeKeys` scope's path segments, as config-graft's
# `--merge-key PATH=FIELD` reads them for that format.
#
# `emptyDocument` is the DESIRED of an entry whose `settings` is null. It is a
# literal rather than the generator's output, so such an entry does not build its
# format's generator (remarshal, for TOML).
{
  json = {
    generator = "json";
    fileExtension = "json";
    emptyDocument = "{}";
    optionName = "managedJson";
    pathSeparator = ".";
    settingsExample = {
      theme = "dark";
      editor.fontSize = 14;
    };
  };
  yaml = {
    generator = "yaml_1_2";
    fileExtension = "yaml";
    emptyDocument = "{}\n";
    optionName = "managedYaml";
    pathSeparator = ".";
    settingsExample = {
      theme = "dark";
      plugins = [ "git" ];
    };
  };
  toml = {
    generator = "toml";
    fileExtension = "toml";
    emptyDocument = "";
    optionName = "managedToml";
    pathSeparator = ".";
    settingsExample = {
      theme = "dark";
      editor.font_size = 14;
    };
  };
  plist = {
    generator = "plist";
    fileExtension = "plist";
    emptyDocument = ''
      <?xml version="1.0" encoding="UTF-8"?>
      <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
      <plist version="1.0">
      <dict/>
      </plist>
    '';
    optionName = "managedPlist";
    pathSeparator = ":";
    settingsExample = {
      NSGlobalDomain.AppleShowAllExtensions = true;
      recentItems = [
        "a"
        "b"
      ];
    };
  };
  xml = {
    generator = "xml";
    fileExtension = "xml";
    emptyDocument = "";
    optionName = "managedXml";
    pathSeparator = "/";
    settingsExample = {
      configuration = {
        gui."@enabled" = true;
        options.minHomeDiskFree = {
          "@unit" = "%";
          "#text" = 1;
        };
        options.listenAddress = [ "default" ];
      };
    };
  };
}
