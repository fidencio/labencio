# Executed over SSH on the bastion. Only supports the single-peer @WG@ topology.
set -euo pipefail
umask 077
cd /etc/wireguard
exec 9<.
flock -w 5 9
ip=$1
op=$2
cidr=$ip/32
die() { echo "$*" >&2; exit 1; }
peer=$(wg show @WG@ peers)
[[ -n $peer && $peer != *$'\n'* ]] || die 'Expected one @WG@ peer'
old=$(wg show @WG@ allowed-ips | cut -f2 | tr ' ' ',')
[[ $(grep -c '^AllowedIPs' @WG@.conf) == 1 ]] && grep -Fxq "AllowedIPs = $old" @WG@.conf || die 'Persistent and live AllowedIPs differ'
[[ ,$old, == *,@PEER@/32,* ]] || die 'Unexpected peer'
[[ $old =~ ^[0-9.,/]+$ ]] || die 'Unexpected AllowedIPs format'
route=$(ip -4 route show exact "$cidr")
if [[ ,$old, == *,$cidr,* ]]; then
    [[ " $route " == *" dev @WG@ "* ]] || die 'WireGuard route missing or conflicting'
    if [[ $op != undo ]]; then echo present; exit 0; fi
    new=${old%,$cidr}
    [[ $new != "$old" ]] && grep -Fxq "AllowedIPs = $new" "$3" || die 'Route changed since apply'
    reverse=add
    action=del
else
    [[ -z $route && $op != undo ]] || die 'Unexpected existing route or rollback state'
    if [[ $op == check ]]; then echo missing; exit 0; fi
    [[ $op == apply ]] || die 'Invalid operation'
    new=$old,$cidr
    reverse=del
    action=add
fi
backup=$(mktemp @WG@.before-labencio.XXXXXXXX)
cp @WG@.conf "$backup"
tmp=$(mktemp .labencio.XXXXXXXX)
trap 'rm -f "$tmp"' EXIT
sed "s|^AllowedIPs = .*|AllowedIPs = $new|" @WG@.conf > "$tmp"
changed=0
rollback() {
    set +e
    if ((changed)); then ip route "$reverse" "$cidr" dev @WG@; fi
    wg set @WG@ peer "$peer" allowed-ips "$old"
    cp "$backup" @WG@.conf
    echo "Update failed. Check $backup and live state." >&2
    exit 1
}
trap rollback ERR
mv "$tmp" @WG@.conf
wg-quick strip @WG@ | grep -Fx "AllowedIPs = $new" >/dev/null
wg set @WG@ peer "$peer" allowed-ips "$new"
ip route "$action" "$cidr" dev @WG@
changed=1
if [[ $op == apply ]]; then ip route get "$ip" | grep 'dev @WG@' >/dev/null; fi
trap - ERR
echo "$backup"
