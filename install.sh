#!/usr/bin/env bash
# Build and install vclip for the current user on GNOME (Wayland):
# binary in ~/.cargo/bin, systemd user service, Super+V shortcut.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
cargo install --path "$here" --locked

unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
mkdir -p "$unit_dir"
cp "$here/vclip.service" "$unit_dir/"
systemctl --user daemon-reload
systemctl --user enable vclip.service
systemctl --user restart vclip.service

# Copyous also grabs Super+V; only one clipboard manager can own the shortcut.
if gnome-extensions list --enabled 2>/dev/null | grep -qx 'copyous@boerdereinar.dev'; then
  gnome-extensions disable copyous@boerdereinar.dev
  echo "Disabled the Copyous extension (re-enable: gnome-extensions enable copyous@boerdereinar.dev)"
fi

# GNOME binds Super+V to the notification list by default; drop just that binding.
tray=$(gsettings get org.gnome.shell.keybindings toggle-message-tray)
if [[ $tray == *"'<Super>v'"* ]]; then
  tray=${tray//"'<Super>v', "/}
  tray=${tray//", '<Super>v'"/}
  tray=${tray//"'<Super>v'"/}
  gsettings set org.gnome.shell.keybindings toggle-message-tray "$tray"
fi

key=org.gnome.settings-daemon.plugins.media-keys
path=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/vclip/
current=$(gsettings get "$key" custom-keybindings)
if [[ $current != *"$path"* ]]; then
  if [[ $current == "@as []" || $current == "[]" ]]; then
    new="['$path']"
  else
    new="${current%]}, '$path']"
  fi
  gsettings set "$key" custom-keybindings "$new"
fi
schema="$key.custom-keybinding:$path"
gsettings set "$schema" name 'vclip clipboard'
gsettings set "$schema" command "$HOME/.cargo/bin/vclip show"
gsettings set "$schema" binding '<Super>v'

echo "vclip installed. Press Super+V. The first paste asks once for 'remote interaction' (auto-paste)."
