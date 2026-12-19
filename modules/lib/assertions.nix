# The build-time guards across entries, which each platform feeds its own way:
# two entries sharing a BASE path, a target or a cfprefsd domain. An entry's own
# guards sit beside what they guard (its format record in `formats.nix`, its
# options in `options.nix`, its platform's module) and ride on its reconciler.
{ lib }:
{
  # Two entries sharing a BASE path, which happens when their names are one path
  # once simplified (`a` and `./a`, `a//b` and `a/b`). home-manager would keep one
  # link and reconcile the other entry against its BASE, and the system toplevel
  # fails to build on the second link. `entries` is a list of
  # `{ option, name, base }`, `base` relative to the platform's BASE root.
  mkSharedBaseAssertions =
    { entries }:
    lib.mapAttrsToList (base: sharing: {
      assertion = builtins.length sharing < 2;
      message = ''
        ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing} share
        the BASE path `${base}`: they name the same path once `.`, `//` and a
        leading or trailing `/` are simplified. Rename one of them.
      '';
    }) (builtins.groupBy (e: e.base) entries);

  # Two entries reconciling one target (or one cfprefsd domain), in one format or
  # across formats. Each reconciles against its own BASE, so a key both set flips
  # on every activation, a key moved between them is pruned by one and re-added by
  # the other, and two formats can't both parse one file. Targets are compared as
  # written, so `a` and `./a` are not caught. `entries` is a list of
  # `{ option, name, target }`, `option` the full option path; `what` names the
  # target in the message.
  mkSharedTargetAssertions =
    { what, entries }:
    lib.mapAttrsToList (target: sharing: {
      assertion = builtins.length sharing < 2;
      message = ''
        ${lib.concatMapStringsSep " and " (e: "${e.option}.\"${e.name}\"") sharing}
        reconcile the same ${what} `${target}`, each against its own BASE: a key
        both set flips on every activation, and a key moved between them is pruned
        by one and re-added by the other. Set the keys in one entry.
      '';
    }) (builtins.groupBy (e: e.target) entries);
}
