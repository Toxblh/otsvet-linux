#!/bin/sh
# Builds Otsvet and installs it for this user: otsvetd, otsvetctl, the call window, their units, and Otsvet as the
# handler of tel: and callto: links. Needs Rust, GStreamer, GTK 4 and libadwaita (their -devel packages).
set -e
cd "$(dirname "$0")"
cargo build --release -p otsvetd -p otsvetctl -p otsvet-call
mkdir -p ~/.local/bin ~/.config/systemd/user ~/.local/share/applications
for b in otsvetd otsvetctl otsvet-call; do install -m 755 "target/release/$b" ~/.local/bin/"$b.new"; mv ~/.local/bin/"$b.new" ~/.local/bin/"$b"; done
install -m 644 data/otsvetd.service data/otsvet-call.service ~/.config/systemd/user/
# The full path: a desktop whose PATH lacks ~/.local/bin would not list the entry, and tel: links would not open it.
sed "s|^Exec=otsvet-call|Exec=$HOME/.local/bin/otsvet-call|" data/dev.otsvet.Call.desktop > ~/.local/share/applications/dev.otsvet.Call.desktop
update-desktop-database ~/.local/share/applications 2>/dev/null || true
xdg-mime default dev.otsvet.Call.desktop x-scheme-handler/tel x-scheme-handler/callto 2>/dev/null || true
# GNOME asks [Added Associations] before the default: Otsvet first there too (another handler, e.g. GSConnect, kept after it).
gio mime x-scheme-handler/tel dev.otsvet.Call.desktop >/dev/null 2>&1 || true
gio mime x-scheme-handler/callto dev.otsvet.Call.desktop >/dev/null 2>&1 || true
systemctl --user daemon-reload
systemctl --user enable --now otsvetd.service otsvet-call.service
systemctl --user restart otsvetd.service otsvet-call.service
echo "Otsvet is installed. Open Otsvet on the phone, then: otsvetctl phones; otsvetctl pair"
# Sandboxed apps (a Flatpak browser) open links through the portal, which keeps its own choice per app: Otsvet there too.
if command -v flatpak >/dev/null; then
    flatpak permissions desktop-used-apps 2>/dev/null | awk '$2 ~ /^x-scheme-handler\/(tel|callto)$/ {print $2, $3}' |
        while read -r kind app; do flatpak permission-set desktop-used-apps "$kind" "$app" dev.otsvet.Call 3 3; done
fi
