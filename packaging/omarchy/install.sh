#!/bin/sh
# Install the phonecam bar widget into Omarchy's user plugins and enable it.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dest="$HOME/.config/omarchy/plugins/phonecam.camera"
rm -rf "$dest"
mkdir -p "$(dirname "$dest")"
cp -r "$here/phonecam.camera" "$dest"
# The shell must see the new folder before it can be enabled.
omarchy-shell shell rescanPlugins >/dev/null 2>&1 || true
omarchy plugin enable phonecam.camera
echo "Installed $dest"
