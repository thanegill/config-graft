# What a NixOS entry tied to a systemd unit (`systemdService`) needs of its own: its
# start-path script, and the check that its two grafts set no key twice.
{
  # The `ExecStartPre` script of a unit-scoped entry's plan (NixOS
  # `systemdService`). It runs as the unit's user with the app stopped, reads
  # DESIRED from the credential named `plan.credential`, and takes BASE from
  # `basePath`, which it replaces only after both grafts succeed, so a failed start
  # retries against the old one. With no `basePath`, BASE is the credential
  # `<credential>-seed`, which holds the BASE kept in the previous generation when
  # the entry has just entered the start path, and `none` otherwise. The unpruned
  # DESIRED is merged second, with `--no-prune` and no BASE, and never reaches
  # `basePath`. A missing or empty target is skipped unless `createIfMissing` is
  # set.
  mkUnitReconcileScript =
    {
      lib,
      pkgs,
      plan,
    }:
    let
      inherit (plan) credential removing unpruned;
      coreutils = "${pkgs.coreutils}/bin";
      graft =
        lib.escapeShellArgs [
          plan.exe
          plan.format.name
        ]
        + lib.optionalString (plan.flags != [ ]) " ${lib.escapeShellArgs plan.flags}";
    in
    pkgs.writeShellScript "config-graft-unit-${lib.strings.sanitizeDerivationName plan.name}" ''
      set -euo pipefail
      umask 077
      _target=${lib.escapeShellArg plan.target}
      _base=${lib.escapeShellArg plan.basePath}
      _desired="$CREDENTIALS_DIRECTORY"/${lib.escapeShellArg credential}
      _seed="$CREDENTIALS_DIRECTORY"/${lib.escapeShellArg "${credential}-seed"}
      ${lib.optionalString (removing || !plan.createIfMissing) ''
        if [[ ! -s "$_target" ]]; then
          printf 'config-graft: %s does not exist yet or is empty; ${
            if removing then "nothing to remove" else "the app creates it, and the next start merges"
          }\n' "$_target"
          exit 0
        fi
      ''}
      _prev=""
      if [[ -e "$_base" ]]; then
        _prev=$_base
      elif [[ -s "$_seed" && "$(${coreutils}/head -c 5 -- "$_seed")" != none ]]; then
        _prev=$_seed
        printf 'config-graft: %s has no BASE yet; using what activation applied last\n' "$_target"
      fi
      printf 'config-graft: ${
        if removing then "Removing what was last applied to" else "Reconciling"
      } %s\n' "$_target"
      ${graft} "$_target" "$_desired" "$_prev"
      ${lib.optionalString (unpruned != null) ''
        ${graft} "$_target" ${lib.escapeShellArg "${unpruned}"} --no-prune
      ''}
      _tmp=$(${coreutils}/mktemp "$_base.XXXXXX")
      trap '${coreutils}/rm -f "$_tmp"' EXIT
      ${coreutils}/cat "$_desired" > "$_tmp"
      ${coreutils}/mv -fT "$_tmp" "$_base"
    '';

  # The key paths `a` and `b` both set, as dotted strings: a key whose value is an
  # attribute set in both is descended into, and any other key both hold is one
  # path. A unit entry's `settings` and `unprunedSettings` must have none.
  overlappingKeys =
    lib: a: b:
    let
      go =
        prefix: x: y:
        lib.concatMap (
          key:
          let
            path = prefix ++ [ key ];
          in
          if builtins.isAttrs x.${key} && builtins.isAttrs y.${key} then
            go path x.${key} y.${key}
          else
            [ (lib.concatStringsSep "." path) ]
        ) (builtins.attrNames (builtins.intersectAttrs x y));
    in
    if builtins.isAttrs a && builtins.isAttrs b then go [ ] a b else [ ];
}
