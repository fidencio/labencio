#!/bin/bash
# Called over an interactive SSH connection with a private PTY.
set -euo pipefail
device=$1 vid=$2 server=$3 client=$4 mac=$5 tree=$6 old=$7 token=$8
SUDO_UID=$9 SUDO_GID=${10}
mode=${11}
loader=${12}
case "$loader" in bootx64.efi|bootaa64.efi) ;; *) exit 2 ;; esac
case "$mode" in test|install) ;; *) exit 2 ;; esac
ns=labencio-install
base=/run/$ns
exec 8>/run/lock/labencio-install.lock
flock -n 8 || exit 1
test -d "/sys/class/net/$device"
test -f "$tree/tftp/$loader"
test -f "$tree/tftp/grub/grub.cfg"
test -d "$tree/http"
test ! -e "/run/netns/$ns"
test ! -e "$base"
umask 022
mkdir -m 755 "$base"
owned=0
cleanup() {
  trap - EXIT HUP INT TERM
  if ((owned)); then
    ip netns pids "$ns" | xargs -r kill || :
    ip netns del "$ns"
  fi
  rm -rf -- "$base"
}
trap cleanup EXIT
trap 'exit 1' HUP TERM INT
ip netns add "$ns"
owned=1
ip link add link "$device" name pxe0 netns "$ns" type vlan id "$vid"
ip -n "$ns" link set lo up
ip -n "$ns" addr add "$server/24" dev pxe0
ip -n "$ns" link set pxe0 up
mkdir -m 700 "$base/$token"
chown "$SUDO_UID" "$base/$token"
in_net() { exec ip netns exec "$ns" "$@"; }
workers=()
if [[ "$mode" == install ]]; then
cp -R "$tree/tftp" "$base/tftp"
# Only rewrite the disposable copy. Keep live-only options before Ubuntu's
# separator so the installer does not copy them to the installed bootloader.
rewrite_menu() {
  local f=$1 masks='' unit
  test ! -L "$f"
  for unit in sleep suspend hibernate hybrid-sleep suspend-then-hibernate; do
    masks+=" systemd.mask=$unit.target"
  done
  sed -i "s/$old:8080/$server:8080/g; s/^set timeout=.*/set timeout=-1/; /^[[:space:]]*linux[[:space:]]/s/ ---/$masks ---/" "$f"
  grep -Fq "$server:8080" "$f"
  awk '/^[[:space:]]*linux[[:space:]]/ {seen=1; if (!/systemd.mask=sleep.target .* ---/) bad=1} END {exit (!seen || bad)}' "$f"
  if [[ -n "${live_key:-}" ]]; then
    if grep -Eq 'autoinstall|ds=nocloud' "$f"; then return 1; fi
    sed -i "/^[[:space:]]*linux[[:space:]]/s|cloud-config-url=/dev/null|'ds=nocloud;s=http://$server:8081/'|g" "$f"
    grep -Fq "ds=nocloud;s=http://$server:8081/" "$f"
  fi
  grub-script-check "$f"
}
rewrite_menu "$base/tftp/grub.cfg"
rewrite_menu "$base/tftp/grub/grub.cfg"
in_net dnsmasq --conf-file=/dev/null --keep-in-foreground --port=0 --interface=pxe0 --bind-interfaces  --dhcp-range="$server,static,255.255.255.0" --dhcp-host="$mac,$client,1h"  --dhcp-ignore='tag:!known' --dhcp-option=3 --dhcp-option=6 --dhcp-leasefile="$base/leases"  --dhcp-boot="$loader,,$server" --enable-tftp --tftp-root="$base/tftp" &
dns=$!
in_net busybox httpd -f -p "$server:8080" -h "$tree/http" &
http=$!
workers=("$dns" "$http")
if [[ -n "${live_key:-}" ]]; then
  mkdir "$base/seed"
  printf 'instance-id: labencio-%s\n' "$token" > "$base/seed/meta-data"
  printf '#cloud-config\nssh_authorized_keys:\n  - %s\n' "$live_key" > "$base/seed/user-data"
  touch "$base/seed/vendor-data"
  in_net busybox httpd -f -p "$server:8081" -h "$base/seed" &
  workers+=("$!")
fi
fi
for port in 22 16992 16993 16994 16995; do
  in_net setpriv --reuid="$SUDO_UID" --regid="$SUDO_GID" --clear-groups \
    systemd-socket-activate --listen="$base/$token/$port" \
    /usr/lib/systemd/systemd-socket-proxyd "$client:$port" &
  workers+=("$!")
done
sleep 2
kill -0 "${workers[@]}"
for port in 22 16992 16993 16994 16995; do test -S "$base/$token/$port"; done
if [[ "$mode" == install ]]; then
ip netns exec "$ns" curl --noproxy '*' -fsS --max-time 10 "tftp://$server/$loader" | cmp - "$base/tftp/$loader"
ip netns exec "$ns" curl --noproxy '*' -fsS --max-time 6 "tftp://$server/grub/grub.cfg" | cmp - "$base/tftp/grub/grub.cfg"
fi
if [[ -n "${live_key:-}" ]]; then
  ip netns exec "$ns" curl --noproxy '*' -fsS --max-time 5 "http://$server:8081/user-data" | cmp - "$base/seed/user-data"
fi
touch "$base/$token/ready"
while test ! -f "$base/$token/stop"; do kill -0 "${workers[@]}"; sleep 2; done
