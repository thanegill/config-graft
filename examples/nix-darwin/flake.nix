{
  description = "config-graft nix-darwin example";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nix-darwin = {
      url = "github:nix-darwin/nix-darwin";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    config-graft = {
      url = "github:thanegill/config-graft";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { nix-darwin, config-graft, ... }:
    {
      # Build with: darwin-rebuild switch --flake .#example
      darwinConfigurations.example = nix-darwin.lib.darwinSystem {
        modules = [
          config-graft.darwinModules.default

          # --- minimal host stub so the example evaluates; replace with yours ---
          {
            nixpkgs.hostPlatform = "aarch64-darwin";
            system.stateVersion = 5;
          }

          # config-graft: system files an app owns and rewrites; reconciled during
          # the postActivation phase with the previous generation as BASE. The
          # attribute name is the target's absolute path (override with `target`).

          # config-graft (1): edited in place: config-graft rewrites the .plist
          # file directly.
          {
            environment.managedPlist."/Library/Preferences/com.acme.editor.plist".settings = {
              ShowLineNumbers = true;
            };
          }

          # config-graft (2): reconciled through cfprefsd: set `cfprefsdDomain` so
          # the merge goes `defaults export` -> config-graft -> `defaults import`,
          # instead of editing the file (whose on-disk copy cfprefsd may override
          # from cache). The id is reconciled as the system-wide domain, by path
          # (/Library/Preferences/com.acme.daemon); a user's own value for a key
          # still overrides it for that user.
          {
            environment.managedPlist."/Library/Preferences/com.acme.daemon.plist" = {
              cfprefsdDomain = "com.acme.daemon";
              settings.LogLevel = "info";
            };
          }

          # config-graft (3): the Dock's system-wide domain, through cfprefsd, with
          # the Dock quit before the reconcile and relaunched after it
          # (`whileRunning.restart`), so it neither keeps its old settings nor
          # writes them back over the import. A system entry quits and relaunches
          # an app as `system.primaryUser`.
          {
            system.primaryUser = "alice";
            environment.managedPlist."/Library/Preferences/com.apple.dock.plist" = {
              cfprefsdDomain = "com.apple.dock";
              settings = {
                autohide = true;
                tilesize = 48;
              };
              whileRunning.restart = [ "com.apple.dock" ];
            };
          }
        ];
      };
    };
}
