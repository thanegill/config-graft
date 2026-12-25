# nix-darwin module: declaratively manage system-level config files an application
# owns and writes to itself, via `environment.managed{Json,Plist,Yaml,Toml,Xml}`.
# The system module is shared (./lib/system.nix); this file wires activation the
# nix-darwin way, appended to the fixed `postActivation` phase, since nix-darwin
# runs only its predefined phases, and builds the Darwin reconciler level.
# The flake applies it with `self` so the default package is this flake's own
# build, so no overlay or `PATH` entry is needed.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  configGraftLib = import ./lib { inherit lib pkgs; };

  systemModule = import ./lib/system.nix {
    inherit config lib pkgs;
    defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
    # Every entry's builder: Darwin's over its format's, with Apple's
    # `/usr/bin/pgrep` and `/usr/bin/defaults` on PATH and
    # `whileRunning.restart`, as the logged-in user nix-darwin's own launchd and
    # defaults modules act as.
    platformBuilder =
      { format, ... }:
      {
        builder = configGraftLib.reconciler.withDarwin format.builder;
        args = lib.optionalAttrs (config.system.primaryUser != null) {
          asUser = config.system.primaryUser;
        };
      };
  };
in
{
  imports = [ systemModule.module ];

  # nix-darwin runs only its predefined phases, so the script is appended to
  # `postActivation`; with no entry left it still forgets the removed ones.
  system.activationScripts.postActivation.text = lib.mkAfter "${systemModule.activationScript}";
}
