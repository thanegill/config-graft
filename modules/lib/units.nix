# What a NixOS entry tied to a systemd unit (`systemdService`) needs of its own: its
# start-path command, and the check that its two grafts set no key twice.
{
  # The `ExecStartPre=` argv of a start-path entry's plan (NixOS `systemdService`
  # with `mode = "startPath"`), one per entry, for `utils.escapeSystemdExecArgs`:
  # `config-graft-start-path`, which reads DESIRED from the unit's credential
  # `plan.credential` and BASE from `basePath`, or from the seed credential beside
  # DESIRED. The flags are the same for both of its grafts.
  mkStartPathArgs =
    {
      lib,
      pkgs,
      plan,
    }:
    let
      scripts = import ../scripts {
        inherit pkgs;
        runSpecs = false;
      };
    in
    [
      (lib.getExe scripts.config-graft-start-path)
      "--format"
      plan.format.name
      "--target"
      plan.target
      "--base-path"
      plan.basePath
      "--credential"
      plan.credential
      "--config-graft"
      plan.exe
    ]
    ++ lib.optionals (plan.unpruned != null) [
      "--unpruned-settings"
      "${plan.unpruned}"
    ]
    ++ lib.optionals (plan.preGraft != null) [
      "--pre-graft"
      plan.preGraft
    ]
    ++ lib.optionals (plan.postGraft != null) [
      "--post-graft"
      plan.postGraft
    ]
    ++ lib.optionals (plan.preGraft != null || plan.postGraft != null) [
      "--phases"
      (lib.getExe scripts.config-graft-phases)
    ]
    ++ lib.optional (plan.removing || !plan.createIfMissing) "--no-create"
    ++ lib.optionals (plan.flags != [ ]) ([ "--" ] ++ plan.flags);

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
