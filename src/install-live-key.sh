#!/bin/bash
# Add NoCloud data to one active isolated installer. Never edit the NAS tree.
set -euo pipefail
server=$1 client=$2 mac=$3 vlan=$4 key=$5
base=/run/labencio-install
ns=labencio-install
systemctl is-active --quiet labencio-install.service
ip -n "$ns" -d link show pxe0 | grep -Fq "802.1Q id $vlan "
ip -n "$ns" -4 -o addr show pxe0 | grep -Fq " $server/24 "
awk -v m="$mac" -v ip="$client" '$2==m && $3==ip {ok=1} END{exit !ok}' "$base/leases"
cd "$base"
test ! -e seed
for f in tftp/grub.cfg tftp/grub/grub.cfg; do
  test -f "$f" && test ! -L "$f"
  grep -Fq "cloud-config-url=/dev/null url=http://$server:8080/ubuntu-" "$f"
  if grep -Eq 'autoinstall|ds=nocloud' "$f"; then exit 1; fi
done
work=$(mktemp -d "$base/.key.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
printf '%s\n' "$key" > "$work/key.pub"
ssh-keygen -lf "$work/key.pub"
mkdir "$work/seed"
printf 'instance-id: labencio-%s\n' "${mac//:/}" > "$work/seed/meta-data"
printf '#cloud-config\nssh_authorized_keys:\n  - %s\n' "$key" > "$work/seed/user-data"
touch "$work/seed/vendor-data"
for f in tftp/grub.cfg tftp/grub/grub.cfg; do
  mkdir -p "$work/${f%/*}"
  sed "/^[[:space:]]*linux[[:space:]]/s|cloud-config-url=/dev/null|'ds=nocloud;s=http://$server:8081/'|g" "$f" > "$work/$f"
  grub-script-check "$work/$f"
  grep -Fq "ds=nocloud;s=http://$server:8081/" "$work/$f"
done
mv "$work/seed" seed
systemd-run --collect --unit=labencio-install-seed --property=BindsTo=labencio-install.service --property=After=labencio-install.service --property=RuntimeMaxSec=3h /usr/bin/env ip netns exec "$ns" /usr/bin/busybox httpd -f -p "$server:8081" -h "$base/seed"
for file in user-data meta-data; do
  ip netns exec "$ns" curl --noproxy '*' --retry 3 --retry-connrefused --max-time 4 -fsS "http://$server:8081/$file" | cmp - "seed/$file"
done
for f in tftp/grub.cfg tftp/grub/grub.cfg; do
  mv "$work/$f" "$f"
done
echo 'Live SSH key verified for the next interactive network boot. No reboot sent.'
