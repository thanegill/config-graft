# The Dock starts again on its new settings, only when they changed.
_: {
  cfprefsdDomain = "com.apple.dock";
  settings = {
    autohide = true;
    show-recents = false;
  };
  reconciler = _: { onChangePhase = "/usr/bin/killall Dock || true"; };
}
