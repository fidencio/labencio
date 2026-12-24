set -eu
export LC_ALL=C
dev=$1
test "$(cat /sys/class/net/$dev/address)" = "$2"
command -v ethtool >/dev/null || { echo "Install ethtool first"; exit 1; }
ethtool "$dev" | grep -E "Supports Wake-on: .*g"
if uuid=$(nmcli -g GENERAL.CON-UUID device show "$dev" 2>/dev/null) && [ "${#uuid}" = 36 ]; then
  nmcli connection modify uuid "$uuid" 802-3-ethernet.wake-on-lan magic
elif networkctl --no-pager status "$dev" | grep -Fq "/run/systemd/network/10-netplan-$dev.network" ||
     networkctl --no-pager status "$dev" | grep -Fq "/run/systemd/network/10-netplan-$dev.link"; then
  netplan set --origin-hint 99-nuc-wake "ethernets.$dev.wakeonlan=true"
  netplan generate
  grep -i "^WakeOnLan=magic" "/run/systemd/network/10-netplan-$dev.link"
else
  echo "Unknown network configuration"
  exit 1
fi
ethtool -s "$dev" wol g
ethtool "$dev" | grep -E "^[[:space:]]*Wake-on: g$"
