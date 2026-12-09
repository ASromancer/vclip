#!/usr/bin/env bash
# Build and install vclip for the current user on GNOME (Wayland):
# binary in cargo's bin dir, systemd user service, Super+V shortcut.
#   ./install.sh               install or update
#   ./install.sh --uninstall   remove the service, binary and shortcut (keeps the history)
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# Where `cargo install` puts binaries.
bin="${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}/bin/vclip"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
tray_key=org.gnome.shell.keybindings
key=org.gnome.settings-daemon.plugins.media-keys
path=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/vclip/
schema="$key.custom-keybinding:$path"

if [[ ${1:-} == --uninstall ]]; then
  systemctl --user disable --now vclip.service 2>/dev/null || true
  rm -f "$unit_dir/vclip.service"
  systemctl --user daemon-reload || true

  current=$(gsettings get "$key" custom-keybindings)
  if [[ $current == *"'$path'"* ]]; then
    new=${current//"'$path', "/}
    new=${new//", '$path'"/}
    new=${new//"'$path'"/}
    [[ $new == "[]" ]] && new="@as []"
    gsettings set "$key" custom-keybindings "$new"
  fi
  for k in name command binding; do
    gsettings reset "$schema" "$k"
  done

  # Give Super+V back to GNOME's notification list.
  tray=$(gsettings get "$tray_key" toggle-message-tray)
  if [[ $tray != *"'<Super>v'"* ]]; then
    if [[ $tray == "@as []" || $tray == "[]" ]]; then
      tray="['<Super>v']"
    else
      tray="${tray%]}, '<Super>v']"
    fi
    gsettings set "$tray_key" toggle-message-tray "$tray"
  fi

  cargo uninstall vclip 2>/dev/null || rm -f "$bin"

  if gnome-extensions list 2>/dev/null | grep -qx 'copyous@boerdereinar.dev'; then
    echo "Copyous is installed; re-enable it with: gnome-extensions enable copyous@boerdereinar.dev"
  fi
  data="${XDG_DATA_HOME:-$HOME/.local/share}/vclip"
  echo "vclip removed. History, images and settings are kept in $data"
  echo "Delete them with: rm -r '$data'"
  exit 0
fi

cargo install --path "$here" --locked
if [[ ! -x $bin ]]; then
  # e.g. install.root set in a cargo config file: the unit and shortcut would point nowhere.
  echo "cargo did not install to $bin; set CARGO_INSTALL_ROOT to where it installs" >&2
  exit 1
fi

# The unit points at the binary cargo just installed (CARGO_INSTALL_ROOT or CARGO_HOME may
# move it away from ~/.cargo/bin). systemd needs % doubled and quotes around spaces.
mkdir -p "$unit_dir"
while IFS= read -r line; do
  if [[ $line == ExecStart=* ]]; then
    printf 'ExecStart="%s" daemon\n' "${bin//%/%%}"
  else
    printf '%s\n' "$line"
  fi
done <"$here/vclip.service" >"$unit_dir/vclip.service"
systemctl --user daemon-reload
systemctl --user enable vclip.service
systemctl --user restart vclip.service

# Copyous also grabs Super+V; only one clipboard manager can own the shortcut.
if gnome-extensions list --enabled 2>/dev/null | grep -qx 'copyous@boerdereinar.dev'; then
  gnome-extensions disable copyous@boerdereinar.dev
  echo "Disabled the Copyous extension (re-enable: gnome-extensions enable copyous@boerdereinar.dev)"
fi

# GNOME binds Super+V to the notification list by default; drop just that binding.
# `./install.sh --uninstall` gives it back.
tray=$(gsettings get "$tray_key" toggle-message-tray)
if [[ $tray == *"'<Super>v'"* ]]; then
  tray=${tray//"'<Super>v', "/}
  tray=${tray//", '<Super>v'"/}
  tray=${tray//"'<Super>v'"/}
  gsettings set "$tray_key" toggle-message-tray "$tray"
fi

current=$(gsettings get "$key" custom-keybindings)
if [[ $current != *"$path"* ]]; then
  if [[ $current == "@as []" || $current == "[]" ]]; then
    new="['$path']"
  else
    new="${current%]}, '$path']"
  fi
  gsettings set "$key" custom-keybindings "$new"
fi
gsettings set "$schema" name 'vclip clipboard'
# gsettings parses the value as a GVariant: a double-quoted string holding the shell-quoted path.
gsettings set "$schema" command "\"'$bin' show\""
gsettings set "$schema" binding '<Super>v'

echo "vclip installed. Press Super+V."
