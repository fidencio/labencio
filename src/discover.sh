set -eu
set -- $SSH_CONNECTION
dev=$(ip -o addr show | awk -v ip="$3" 'split($4,a,"/") && a[1]==ip {print $2; exit}')
test -e "/sys/class/net/$dev/device" && test ! -d "/sys/class/net/$dev/wireless" ||
  { echo "Connect via physical Ethernet for setup." >&2; exit 1; }
echo "$dev $(cat /sys/class/net/$dev/address)"
