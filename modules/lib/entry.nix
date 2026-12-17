# Each entry's plan: the plain facts every platform module and renderer reads
# (`planFileEntry`, `planDirectoryEntry`), and what they are built from: the DESIRED
# store path, the flags each graft takes, and the name an entry's BASE is kept
# under, plus the path a system module hands `defaults` for a domain
# (`systemDomain`). Flags are kept as argv, one list element per argument, so a
# renderer quotes them for whatever runs them: a shell, or a systemd `Exec` line.
let
  # The attribute *policy* flags of a directory entry, separate from `--manage-root`:
  # the policy says which attributes are reconciled at all, `--manage-root` says
  # whether the target's own attributes are among them. A reconcile wants both; a
  # caller with a DESIRED tree of its own making wants only the policy.
  directoryPolicyFlags =
    { lib, entry }:
    lib.optional entry.noOwner "--no-owner"
    ++ lib.optionals (entry.xattrs != "all") [
      "--xattrs"
      entry.xattrs
    ];

  # The write flags of a byte-format file entry: how the result is encoded, and
  # whether a symlinked target is written through. A `cfprefsdDomain` entry takes
  # neither, since it writes a scratch file of its own.
  fileWriteFlags =
    {
      lib,
      format,
      entry,
    }:
    lib.optionals (format.name == "plist" && entry.binary) [
      "--plist-format"
      "binary"
    ]
    ++ lib.optional entry.followSymlinks "--follow-symlinks";

  # A byte-format entry's `mergeKeys`, one flag per spec, for every graft it runs.
  # `=` keeps a spec that starts with `-` from reading as a flag of its own.
  mergeKeyFlags = { entry }: map (spec: "--merge-key=${spec}") entry.mergeKeys;

  # A `preGraft` or `postGraft` string as the program config-graft-phases runs, or
  # null, for a blank one too. writeShellApplication shellchecks it and runs it
  # under `set -euo pipefail`; the first line names the variables the runner
  # exports, which shellcheck would otherwise call unassigned, and fails a run
  # without them.
  hookScript =
    { pkgs, lib }:
    name: text:
    if text == null || builtins.match "[[:space:]]*" text != null then
      null
    else
      lib.getExe (
        pkgs.writeShellApplication {
          name = lib.strings.sanitizeDerivationName "config-graft-${name}";
          text = ''
            : "''${target:?}" "''${original:?}" "''${decoded:?}" "''${out:?}"
          ''
          + text;
        }
      );

  # Whether a byte-format entry does anything: one with `settings = {}` and no
  # `source` is inert. `settings = null` is active: it removes what was applied.
  isActive = entry: entry.settings != { } || entry.source != null;

  # An entry's attribute name may be a path (e.g. ".config/app/config.json"). The
  # path its BASE is kept at in the generation is named by systemd's path
  # escaping: `/` becomes `-`, and a literal `-`, a leading `.` and other
  # punctuation become `\xNN`, which is reversible, so two names that are
  # different paths never share a BASE. The path is simplified first, so `a//b`,
  # `./a`, `a/` and `/a` name the same BASE as `a/b`, `a`, `a` and `a`
  # (`mkEntryAssertions` refuses two such entries); a `..` it cannot resolve is
  # refused here, naming the entry, rather than in the escape's own message.
  baseName =
    {
      lib,
      option,
      name,
    }:
    let
      escaped = builtins.tryEval ((import ./escape-systemd-path.nix lib).escapeSystemdPath name);
    in
    if escaped.success then
      escaped.value
    else
      throw "${option}.\"${name}\": an entry's name must be a path without a `..` it cannot resolve, and not `.`, since it names where the entry's BASE is kept.";

  # DESIRED as `postGenerate` leaves it, or as built when the entry has none. The
  # hook edits a writable copy, file or tree, as `$out`; the copy sits in the
  # build directory, since a tool that writes a temporary file beside the one it
  # edits (`sed -i`) cannot write to the store directory a single-file `$out`
  # sits in. `-H` copies what a symlinked `source` (a file in a `symlinkJoin`)
  # names, and leaves the links inside a tree as links.
  withPostGenerate =
    {
      lib,
      pkgs,
      name,
      entry,
    }:
    desired:
    let
      hook = entry.postGenerate or null;
    in
    if hook == null || builtins.match "[[:space:]]*" hook != null then
      desired
    else
      pkgs.runCommandLocal name { } ''
        cp -RH --preserve=mode -- ${lib.escapeShellArg "${desired}"} edited
        chmod -R u+w -- edited
        out=$PWD/edited ${
          lib.getExe (
            pkgs.writeShellApplication {
              name = "config-graft-post-generate";
              text = ''
                : "''${out:?}"
              ''
              + hook;
            }
          )
        }
        cp -r -- edited "$out"
      '';

  # A directory entry's DESIRED: its `source` tree, or an empty one when `source`
  # is null. It is also the entry's BASE, so a later generation prunes nothing.
  # `postGenerate` edits a `source` tree, never the empty one.
  directoryDesired =
    {
      lib,
      pkgs,
      name,
      entry,
    }:
    if entry.source != null then
      withPostGenerate {
        inherit lib pkgs entry;
        name = lib.strings.sanitizeDerivationName "managed-directory-${name}";
      } entry.source
    else
      pkgs.emptyDirectory;

  # DESIRED store path for one entry: a pre-built `source` when given, the format's
  # empty document when `settings` is null, otherwise generated from `settings` by
  # the entry's `pkgs.formats` generator. A plist entry with `binary = true` runs
  # that same generator and converts its output to a binary plist with libplist's
  # `plistutil`, so the entry's `format` override still decides how `settings` is
  # serialized. `-s` sorts keys for byte-stable output; key order is irrelevant to
  # reconcile. `postGenerate` runs last, on the converted bytes, and never on the
  # empty document.
  #
  # The intermediate is XML holding raw bytes that XML 1.0 forbids (the ESC 0x1B
  # separators in `NSUserKeyEquivalents`), which `plistutil` accepts. It exists only
  # inside this build and is consumed immediately, so a stricter parser some day
  # fails the build loudly rather than corrupting a DESIRED at activation time.
  mkDesired =
    {
      lib,
      pkgs,
      format,
      name,
      entry,
    }:
    let
      storeName = lib.strings.sanitizeDerivationName "managed-${format.name}-${name}";
      generated = entry.format.generate storeName entry.settings;
    in
    if entry.settings == null && entry.source == null then
      pkgs.writeText storeName format.emptyDocument
    else
      withPostGenerate
        {
          inherit lib pkgs entry;
          name = storeName;
        }
        (
          if entry.source != null then
            entry.source
          else if format.name == "plist" && entry.binary then
            pkgs.runCommand storeName { nativeBuildInputs = [ pkgs.libplist ]; } ''
              ${lib.getExe pkgs.libplist} -f bin -s -i ${generated} -o $out
            ''
          else
            generated
        );
in
{
  inherit
    baseName
    directoryDesired
    mkDesired
    ;

  # One byte-format entry's facts, worked out once and read by every renderer: what
  # kind of entry it is, whether it does anything, its DESIRED, the flags each of
  # its grafts takes, and the options a platform may lack (`createIfMissing`,
  # `unit`, `mode`, `basePath`), defaulted. A platform module adds where the entry
  # lives (`target`, `domain`, `baseRel`, `base`, and in the system modules
  # `credential`, `seed` and `leftoverBase`). Every field is lazy, so reading `unit`
  # never forces `settings`.
  planFileEntry =
    {
      lib,
      pkgs,
      format,
      option,
      name,
      entry,
    }:
    let
      unprunedSettings = entry.unprunedSettings or { };
    in
    {
      inherit
        format
        option
        name
        entry
        ;
      kind = if format.name == "plist" && entry.cfprefsdDomain != null then "domain" else "file";
      # An entry with only `unprunedSettings` (NixOS) is active too.
      active = isActive entry || unprunedSettings != { };
      removing = entry.source == null && entry.settings == null;
      desired = mkDesired {
        inherit
          lib
          pkgs
          format
          name
          entry
          ;
      };
      # Whether DESIRED comes from a build, as `sourceType` requires of an entry
      # that keeps BASE in the generation.
      desiredInStore =
        entry.source == null || builtins.isPath entry.source || lib.types.pathInStore.check entry.source;
      unpruned =
        if unprunedSettings == { } then
          null
        else
          mkDesired {
            inherit lib pkgs format;
            name = "${name}-unpruned";
            entry = entry // {
              source = null;
              settings = unprunedSettings;
            };
          };
      # Every graft of a file takes these, the main one and the unpruned one, in
      # activation and in the start path alike.
      flags = fileWriteFlags { inherit lib format entry; } ++ mergeKeyFlags { inherit entry; };
      # A domain's graft writes a scratch file of its own, so it takes only the
      # merge keys.
      domainFlags = mergeKeyFlags { inherit entry; };
      createIfMissing = entry.createIfMissing or true;
      unit = entry.systemdService or null;
      # NixOS: where a `systemdService` entry is merged, and where its start path
      # keeps BASE.
      mode = entry.mode or "activation";
      basePath = entry.basePath or null;
      inherit (entry.whileRunning) skip restart quitTimeout;
      exe = lib.getExe entry.package;
      preGraft = hookScript { inherit pkgs lib; } "pre-graft-${name}" (entry.preGraft or null);
      postGraft = hookScript { inherit pkgs lib; } "post-graft-${name}" (entry.postGraft or null);
    };

  # A directory entry's facts, as `planFileEntry` gives a byte-format entry's; the
  # platform module adds `target` and `baseRel`.
  planDirectoryEntry =
    {
      lib,
      pkgs,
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
      desired = directoryDesired {
        inherit
          lib
          pkgs
          name
          entry
          ;
      };
      # The empty tree is a store directory, so managing the root would stamp its
      # mode and ownership onto the target.
      flags =
        lib.optional (entry.manageRoot && !removing) "--manage-root"
        ++ directoryPolicyFlags { inherit lib entry; };
      inherit (entry.whileRunning) skip restart quitTimeout;
      exe = lib.getExe entry.package;
    };

  # What the system modules hand `defaults` for a `cfprefsdDomain`. As root,
  # `defaults <id>` addresses root's own user domain, which only root's processes
  # read (/private/var/root/Library/Preferences); the system-wide (any-user) domain
  # is the file under /Library/Preferences, which `defaults` takes as a path.
  # Anything already holding a `/` is taken to be a path and passed through.
  systemDomain =
    domain:
    if builtins.match ".*/.*" domain != null then
      domain
    else if
      builtins.elem domain [
        "NSGlobalDomain"
        "-g"
        "-globalDomain"
      ]
    then
      "/Library/Preferences/.GlobalPreferences"
    else
      "/Library/Preferences/${domain}";
}
