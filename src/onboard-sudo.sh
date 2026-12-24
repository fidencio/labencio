set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
test "$SUDO_USER" = "$1"
dest="/etc/sudoers.d/99-labencio-$1"
test ! -e "$dest" && test ! -L "$dest" || exit 1
visudo -c
tmp=$(mktemp /etc/sudoers.d/.labencio.XXXXXXXX)
trap 'rm -f "$tmp"' EXIT
printf '%s ALL=(ALL:ALL) NOPASSWD: ALL\n' "$1" > "$tmp"
chmod 0440 "$tmp"
visudo -c -f "$tmp"
ln "$tmp" "$dest"
if ! visudo -c || ! runuser -u "$1" -- sudo -kn true; then
    unlink "$dest"
    exit 1
fi
