#!/bin/bash
# Called over an interactive SSH connection with a private PTY.
set -euo pipefail
device=$1 vid=$2 server=$3 client=$4 mac=$5 tree=$6 old=$7 token=$8
SUDO_UID=$9 SUDO_GID=${10}
mode=${11}
case "$mode" in test|install) ;; *) exit 2 ;; esac
ns=labencio-install
base=/run/$ns
exec 8>/run/lock/labencio-install.lock
flock -n 8 || exit 1
test -d "/sys/class/net/$device"
test -f "$tree/tftp/bootx64.efi"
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
  grub-script-check "$f"
}
rewrite_menu "$base/tftp/grub.cfg"
rewrite_menu "$base/tftp/grub/grub.cfg"
in_net dnsmasq --conf-file=/dev/null --keep-in-foreground --port=0 --interface=pxe0 --bind-interfaces  --dhcp-range="$server,static,255.255.255.0" --dhcp-host="$mac,$client,1h"  --dhcp-ignore='tag:!known' --dhcp-option=3 --dhcp-option=6 --dhcp-leasefile="$base/leases"  --dhcp-boot="bootx64.efi,,$server" --enable-tftp --tftp-root="$base/tftp" &
dns=$!
in_net busybox httpd -f -p "$server:8080" -h "$tree/http" &
http=$!
workers=("$dns" "$http")
fi
in_net setpriv --reuid="$SUDO_UID" --regid="$SUDO_GID" --clear-groups python3 - "$base/$token" "$client" <<'PY' &
import os,select,socket,sys,threading
def relay(conn, port):
    with conn, socket.create_connection((sys.argv[2],port),8) as peer:
        peer.settimeout(None)
        while True:
            for src in select.select([conn,peer],[],[])[0]:
                buf=src.recv(65536)
                if not buf: return
                (peer if src is conn else conn).sendall(buf)
socks={}
for port in (22,16992,16994):
    sock=socket.socket(socket.AF_UNIX)
    sock.bind(os.path.join(sys.argv[1],str(port)))
    sock.listen()
    socks[sock]=port
while True:
    for s in select.select(list(socks),[],[])[0]:
        threading.Thread(target=relay,args=(s.accept()[0],socks[s]),daemon=True).start()
PY
relay=$!
sleep 2
kill -0 "$relay" "${workers[@]}"
test -S "$base/$token/22"
if [[ "$mode" == install ]]; then
ip netns exec "$ns" curl --noproxy '*' -fsS --max-time 6 "tftp://$server/grub/grub.cfg" | cmp - "$base/tftp/grub/grub.cfg"
fi
touch "$base/$token/ready"
while test ! -f "$base/$token/stop"; do kill -0 "$relay" "${workers[@]}"; sleep 2; done
