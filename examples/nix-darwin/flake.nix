{
  description = "config-graft nix-darwin example";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nix-darwin = {
      url = "github:nix-darwin/nix-darwin";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    config-graft = {
      # In a copy outside this repository, use "github:thanegill/config-graft".
      url = "path:../..";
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
          # the postActivation phase, with what each applied last as BASE. The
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

          # config-graft (3): MeetingBar's system-wide domain, through cfprefsd,
          # with the app quit before the reconcile and relaunched after it
          # (`restartIfChanged`), so it starts with the new settings. A system
          # entry quits and relaunches an app as `system.primaryUser`. A user's own
          # domain is home-manager's to reconcile (`home.managedPlist`).
          {
            system.primaryUser = "alice";
            environment.managedPlist."/Library/Preferences/leits.MeetingBar.plist" = {
              cfprefsdDomain = "leits.MeetingBar";
              settings = {
                showEventDetails = true;
                menuEventTitleLength = 60;
              };
              restartIfChanged = [ "leits.MeetingBar" ];
            };
          }
        ];
      };
    };
}
