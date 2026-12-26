# A Chromium profile is merged only while no Chromium has it open.
_: {
  settings = {
    bookmark_bar.show_on_all_tabs = true;
    download.prompt_for_download = true;
  };
  reconciler = _: {
    postGuard = ''
      # A link to `<host>-<pid>`, which Chromium makes in the data directory it has
      # open and a crash leaves behind.
      lock=$(readlink "''${target%/Default/*}/SingletonLock" || true)
      host=''${lock%-*} pid=''${lock##*-}
      if [[ -n $lock && $host != "$(uname -n)" ]]; then
        warn "Leaving $target alone: Chromium on $host has the profile open"
        exit 0
      elif [[ -n $lock ]] && kill -0 "$pid" 2>/dev/null; then
        warn "Leaving $target alone: Chromium has the profile open, as process $pid"
        exit 0
      fi
    '';
  };
}
