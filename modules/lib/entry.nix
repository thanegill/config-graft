# Each entry's plan: the plain facts every platform module and renderer reads
# (`planFileEntry`, `planDirectoryEntry`), worked out from its format record
# (`formats/`), and the flags each graft takes. Flags are kept as argv, one list
# element per argument, so a renderer quotes them for whatever runs them: a shell,
# or a systemd `Exec` line.
{
  lib,
  pkgs,
  mkDesired,
  entryAssertions,
}:
let
  inherit (import ./base-key.nix { inherit lib; }) baseKey;
  inherit (import ./xml.nix) xmlListPaths;

  # The attribute *policy* flags of a directory entry, separate from `--manage-root`:
  # the policy says which attributes are reconciled at all, `--manage-root` says
  # whether the target's own attributes are among them. A reconcile wants both; a
  # caller with a DESIRED tree of its own making wants only the policy.
  directoryPolicyFlags =
    entry:
    lib.optional entry.noOwner "--no-owner"
    ++ lib.optionals (entry.xattrs != "all") [
      "--xattrs"
      entry.xattrs
    ];

  # The write flags of a byte-format file entry: how the result is encoded, and
  # whether a symlinked target is written through. A `cfprefsdDomain` entry takes
  # neither, since it writes a scratch file of its own.
  fileWriteFlags =
    { format, entry }:
    lib.optionals (format.name == "plist" && entry.binary) [
      "--plist-format"
      "binary"
    ]
    ++ lib.optional entry.followSymlinks "--follow-symlinks";

  # A byte-format entry's `mergeKeys`, one flag per spec, for every graft it runs.
  # `=` keeps a spec that starts with `-` from reading as a flag of its own.
  mergeKeyFlags = entry: map (spec: "--merge-key=${spec}") entry.mergeKeys;

  # An XML entry's `--list` paths: its `lists`, and those of its `settings` and
  # `unprunedSettings`, since the two grafts take one flags list and a one-item
  # list either declares must stay a list in both.
  listFlags =
    { format, entry }:
    lib.optionals (format.name == "xml") (
      map (path: "--list=${path}") (
        lib.unique (
          xmlListPaths lib entry.settings ++ xmlListPaths lib (entry.unprunedSettings or { }) ++ entry.lists
        )
      )
    );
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
      # Every graft of a file takes these, the main one and the unpruned one, in
      # activation and in the start path alike.
      flags =
        fileWriteFlags { inherit format entry; }
        ++ mergeKeyFlags entry
        ++ listFlags { inherit format entry; };
      # A domain's graft writes a scratch file of its own, so it takes only the
      # merge keys.
      domainFlags = mergeKeyFlags entry;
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
      # The empty tree is a store directory, so managing the root would stamp its
      # mode and ownership onto the target.
      flags = lib.optional (entry.manageRoot && !removing) "--manage-root" ++ directoryPolicyFlags entry;
      inherit (entry.whileRunning) skip restart quitTimeout;
      exe = lib.getExe entry.package;
    };
}
