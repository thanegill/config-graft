# AdGuard Home checks a merge before it is written.
{ config, lib }:
{
  systemdService = "adguardhome";
  settings.dns.upstream_dns = [ "https://dns.quad9.net/dns-query" ];
  reconciler = _: {
    preGraft = ''
      # The merge as it will be written, in a private file of the service's user that
      # is removed when the run ends. AdGuard Home's check rewrites the file it reads,
      # so it never gets the real one.
      candidate=$(asServiceUser mktemp)
      tempFiles+=("$candidate")
      config-graft "$format" "$target" "$desired" "$base" "''${configGraftArgs[@]}" --stdout |
        asServiceUser tee -- "$candidate" >/dev/null

      # `exit 0` skips the entry, so DNS keeps running on the old settings. `exit 1`
      # would keep the service from starting instead.
      if ! asServiceUser ${lib.getExe config.services.adguardhome.package} --check-config -c "$candidate"; then
        warn "Leaving $target alone: AdGuard Home refuses the merged settings"
        exit 0
      fi
    '';
  };
}
