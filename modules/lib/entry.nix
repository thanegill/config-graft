# Each entry's plan: the plain facts every platform module and renderer reads
# (`planFileEntry`, `planDirectoryEntry`), worked out from its format record
# (`formats/`). Its flags are the entry's `args`, argv with one list element per
# argument, so a renderer quotes them for whatever runs them: a shell, or a
# systemd `Exec` line.
{
  lib,
  pkgs,
  mkDesired,
  entryAssertions,
}:
let
  inherit (import ./base-key.nix { inherit lib; }) baseKey;
in
{
  # One byte-format entry's facts, worked out once and read by every renderer: what
  # kind of entry it is, whether it does anything, its DESIRED, the flags each of
  # its grafts takes, and the options a platform may lack (`createIfMissing`,
  # `unit`, `mode`, `basePath`), defaulted. A platform module adds where the entry
  # lives (`target`, `domain`, `baseRel`, `base`, and in the system modules
  # `credential`, `seed` and `leftoverBase`). Every field is lazy, so reading `unit`
  # never forces `settings`.
  planFileEntry =
    {
      format,
      option,
      name,
      entry,
    }:
    let
      unprunedSettings = entry.unprunedSettings or { };
      attributes = format.attributes { inherit name entry; };
      context = {
        id = "${option}.\"${name}\"";
        inherit entry;
      };
      isDomain = format.name == "plist" && entry.cfprefsdDomain != null;
    in
    {
      inherit
        format
        option
        name
        entry
        ;
      kind = if isDomain then "domain" else "file";
      # What names its BASE under the platform's BASE root.
      baseKey = baseKey { inherit option name; };
      # The guards of its format record, a domain's own when it is one, then its
      # options'.
      assertions =
        (if isDomain then format.domain else format).assertions context ++ entryAssertions context;
      inherit (attributes) active desired;
      removing = entry.source == null && entry.settings == null;
      # Whether DESIRED comes from a build, as `sourceType` requires of an entry
      # that keeps BASE in the generation.
      desiredInStore =
        entry.source == null || builtins.isPath entry.source || lib.types.pathInStore.check entry.source;
      unpruned =
        if unprunedSettings == { } then
          null
        else
          mkDesired {
            inherit format;
            name = "${name}-unpruned";
            entry = entry // {
              source = null;
              settings = unprunedSettings;
            };
          };
      # Every graft of the entry takes these, the main one and the unpruned one, in
      # activation and in the start path alike.
      flags = entry.args;
      createIfMissing = entry.createIfMissing or true;
      unit = entry.systemdService or null;
      # NixOS: where a `systemdService` entry is merged, and where its start path
      # keeps BASE.
      mode = entry.mode or "activation";
      basePath = entry.basePath or null;
      inherit (entry.whileRunning) skip restart quitTimeout;
      exe = lib.getExe entry.package;
    };

  # A directory entry's facts, as `planFileEntry` gives a byte-format entry's; the
  # platform module adds `target` and `baseRel`.
  planDirectoryEntry =
    {
      option,
      name,
      entry,
    }:
    let
      removing = entry.source == null;
    in
    {
      inherit
        option
        name
        entry
        removing
        ;
      kind = "directory";
      baseKey = baseKey { inherit option name; };
      assertions = entryAssertions {
        id = "${option}.\"${name}\"";
        inherit entry;
      };
      desired = if removing then pkgs.emptyDirectory else entry.source;
      flags = entry.args;
      inherit (entry.whileRunning) skip restart quitTimeout;
      exe = lib.getExe entry.package;
    };
}
