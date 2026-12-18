# NixOS module: declaratively manage system-level config files an application owns
# and writes to itself, via `environment.managed{Json,Plist,Yaml,Toml,Xml}`. The
# system module is shared (./lib/system.nix); this file only wires activation the
# NixOS way, a named `config-graft` activation script run via the activation
# topological sort. The flake applies it with `self` so the default package is this
# flake's own build, so no overlay or `PATH` entry is needed.
#
# The snippets share the activate script's shell, so `config-graft-etc-static`,
# which `etc` waits for, records where /etc/static points before `etc` repoints it
# at this generation, and the reconcile reads that as its BASE root. Under an
# overlay /etc there is no /etc/static and the record stays empty.
#
# `unitScoped` adds the `systemdService` option: such an entry is merged only
# while that systemd unit is stopped, in activation or in the unit's start path
# (`mode`), and restarts the unit when its DESIRED changes, through a drop-in in
# `systemd.packages`.
{ self }:
{
  config,
  lib,
  pkgs,
  utils,
  ...
}:
import ./lib/system.nix {
  inherit
    config
    lib
    pkgs
    utils
    ;
  defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
  baseInEtc = true;
  unitScoped = true;
  activationWiring = script: {
    config-graft-etc-static.text = ''
      _configGraftEtcStatic=""
      if [[ -e /etc/static ]]; then
        _configGraftEtcStatic=$(readlink -f /etc/static)
      fi
    '';
    etc.deps = [ "config-graft-etc-static" ];
    config-graft = {
      deps = [ "etc" ];
      text = ''${script} "$systemConfig" "$_configGraftEtcStatic"'';
    };
  };
}
