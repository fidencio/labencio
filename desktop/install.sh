#!/bin/sh
# Install for the current GNOME user, after validating this build and configuration.
set -eu
cd "$(dirname "$0")/.."
bin=$HOME/.local/bin/labencio
share=$HOME/.local/share
unit=labencio-wallpaper.service
dir=$HOME/.config/systemd/user
build=target/release/labencio
if [ -x ./labencio ]; then build=./labencio; fi
test -n "${XDG_RUNTIME_DIR:-}"
test -z "${LABENCIO_CONFIG:-}" || { echo "Use the default config for the systemd user service." >&2; exit 1; }
preview=$(mktemp -d)
trap 'rm -rf "$preview"' EXIT
"$build" wallpaper --preview "$preview/labencio"
(
    case "${WAYLAND_DISPLAY:-}" in
        ''|/*) ;;
        *) export WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ;;
    esac
    XDG_RUNTIME_DIR="$preview" "$build" desktop --test
)
mkdir -p "$HOME/.local/bin" "$dir" "$share/applications" "$share/labencio"
install -m 755 "$build" "$bin.new"
mv "$bin.new" "$bin"
install -m 644 "desktop/$unit" "$dir/$unit"
cat > "$share/applications/org.labencio.Map.desktop" <<LAUNCHER
[Desktop Entry]
Type=Application
Name=Labencio
Comment=Explore the live lab map
Exec="$bin" desktop
Icon=network-workgroup
Terminal=false
Categories=Network;Utility;
LAUNCHER
systemctl --user daemon-reload
systemctl --user enable "$unit"
touch "$preview/start"
systemctl --user restart "$unit"
xml=$share/labencio/live.xml
for i in $(seq 1 90); do
    if [ "$xml" -nt "$preview/start" ]; then break; fi
    sleep 1
done
[ "$xml" -nt "$preview/start" ] || { echo "Check journalctl --user -u $unit" >&2; exit 1; }
for key in picture-uri picture-uri-dark; do
    gsettings set org.gnome.desktop.background "$key" "file://$xml"
done
base=org.gnome.settings-daemon.plugins.media-keys
path=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/labencio/
item=$base.custom-keybinding:$path
gsettings set "$item" name Labencio
gsettings set "$item" binding '<Super><Alt>b'
gsettings set "$item" command "'\"$bin\" desktop'"
paths=$(gsettings get "$base" custom-keybindings)
case "$paths" in
    *"'$path'"*) ;;
    '[]'|'@as []') gsettings set "$base" custom-keybindings "['$path']" ;;
    *) gsettings set "$base" custom-keybindings "${paths%?}, '$path']" ;;
esac
