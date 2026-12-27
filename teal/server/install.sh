#!/bin/sh
# Installs Teal as a service, or updates it. Run with: sudo sh install.sh
set -eu
cd "$(dirname "$0")"
[ "$(id -u)" = 0 ] || { echo "Run this as root: sudo sh install.sh" >&2; exit 1; }
command -v systemctl >/dev/null || {
  echo "This needs systemd. Without it, run: ./teal-server setup, then ./teal-server run" >&2
  exit 1
}

home=/var/lib/teal
if ! id teal >/dev/null 2>&1; then
  useradd --system --user-group --home-dir "$home" --shell /usr/sbin/nologin teal
fi
install -d -o teal -g teal -m 750 "$home" "$home/data"
systemctl stop teal 2>/dev/null || true
install -m 755 teal-server /usr/local/bin/teal-server
install -m 644 teal.service /etc/systemd/system/teal.service

if [ ! -f "$home/data/settings.json" ]; then
  setpriv --reuid teal --regid teal --init-groups env HOME="$home" \
    /usr/local/bin/teal-server --data "$home/data" setup
fi
systemctl daemon-reload
systemctl enable --now teal
echo
echo "Teal runs now, and starts with this computer. What it says: journalctl -u teal"
echo "If a firewall is on, allow the port you chose, for example: ufw allow 8443/tcp"
