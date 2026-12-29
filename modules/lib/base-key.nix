# An entry's BASE key (`baseKey`). Its attribute name may be a path (e.g.
# ".config/app/config.json"). Its BASE link is named by systemd's path escaping
# (`escape-systemd-path.nix`): `/` becomes `-`, and a literal `-`, a leading `.`
# and other punctuation become `\xNN`, which is reversible, so two names that are
# different paths never share a BASE. No key starts with a `.`, which
# `config-graft-activate` relies on for its temporary names. The path is simplified
# first, so `a//b`, `./a`, `a/` and `/a` name the same BASE as `a/b`, `a`, `a` and
# `a` (the modules refuse two such entries); a `..` it cannot resolve is refused
# here, naming the entry, rather than in the escape's own message.
{ lib }:
{
  baseKey =
    { option, name }:
    let
      escaped = builtins.tryEval ((import ./escape-systemd-path.nix lib).escapeSystemdPath name);
    in
    if escaped.success then
      escaped.value
    else
      throw "${option}.\"${name}\": an entry's name must be a path without a `..` it cannot resolve, and not `.`, since it names where the entry's BASE is kept.";
}
