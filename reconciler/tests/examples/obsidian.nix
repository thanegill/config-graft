# A vault's settings are merged only while Obsidian is closed and the vault exists.
_: {
  settings.alwaysUpdateLinks = true;
  skipIfRunning = [ "md.obsidian" ];
  reconciler = _: {
    preCheckTarget = ''
      vault=''${target%/.obsidian/*}
      if [[ ! -d $vault ]]; then
        warn "Leaving $target alone: there is no vault at $vault"
        exit 0
      fi
    '';
  };
}
