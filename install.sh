#!/bin/sh
# Builds Otsvet and installs it for this user: otsvetd, otsvetctl, the call window, their units, and Otsvet as the
# handler of tel: and callto: links. Needs Rust, GStreamer, GTK 4 and libadwaita (their -devel packages).
set -e
cd "$(dirname "$0")"
# A release's tarball carries the programs built (bin/); from the source they are built here.
if [ -x bin/otsvetd ] && [ -x bin/otsvetctl ] && [ -x bin/otsvet-call ]; then
    built=bin
else
    # Error reports go somewhere only in a build given a DSN: OTSVET_DSN, or the developer's ~/.otsvet-dsn.
    if [ -z "$OTSVET_DSN" ] && [ -r ~/.otsvet-dsn ]; then OTSVET_DSN=$(cat ~/.otsvet-dsn); export OTSVET_DSN; fi
    cargo build --release -p otsvetd -p otsvetctl -p otsvet-call
    built=target/release
fi
mkdir -p ~/.local/bin ~/.config/systemd/user ~/.local/share/applications
for b in otsvetd otsvetctl otsvet-call; do install -m 755 "$built/$b" ~/.local/bin/"$b.new"; mv ~/.local/bin/"$b.new" ~/.local/bin/"$b"; done
install -m 644 data/otsvetd.service data/otsvet-call.service ~/.config/systemd/user/
# The full path: a desktop whose PATH lacks ~/.local/bin would not list the entry, and tel: links would not open it.
sed "s|^Exec=otsvet-call|Exec=$HOME/.local/bin/otsvet-call|" data/dev.otsvet.Call.desktop > ~/.local/share/applications/dev.otsvet.Call.desktop
update-desktop-database ~/.local/share/applications 2>/dev/null || true
xdg-mime default dev.otsvet.Call.desktop x-scheme-handler/tel x-scheme-handler/callto 2>/dev/null || true
# GNOME asks [Added Associations] before the default: Otsvet first there too (another handler, e.g. GSConnect, kept after it).
gio mime x-scheme-handler/tel dev.otsvet.Call.desktop >/dev/null 2>&1 || true
gio mime x-scheme-handler/callto dev.otsvet.Call.desktop >/dev/null 2>&1 || true
# GNOME: the call window above every other window (an app cannot ask for it on Wayland). A new extension is seen by
# the shell from the next login.
if command -v gnome-extensions >/dev/null; then
    rm -rf ~/.local/share/gnome-shell/extensions/otsvet@toxblh.github.io
    mkdir -p ~/.local/share/gnome-shell/extensions
    cp -r gnome-extension/otsvet@toxblh.github.io ~/.local/share/gnome-shell/extensions/
    gnome-extensions enable otsvet@toxblh.github.io 2>/dev/null ||
        gsettings set org.gnome.shell enabled-extensions "$(python3 -c 'import ast,sys; l=ast.literal_eval(sys.argv[1]); u="otsvet@toxblh.github.io"; print(l if u in l else l+[u])' "$(gsettings get org.gnome.shell enabled-extensions | sed "s/^@as //")")"
fi
# The computer is no Bluetooth speaker of the phone, and turns a call's sound away until a call is taken here. Read
# when WirePlumber starts: started anew only when the file changed (the sound stops for a moment).
wp=~/.config/wireplumber/wireplumber.conf.d
if ! cmp -s data/51-otsvet.conf "$wp/51-otsvet.conf"; then
    mkdir -p "$wp"
    install -m 644 data/51-otsvet.conf "$wp/51-otsvet.conf"
    systemctl --user try-restart wireplumber.service || true
fi
systemctl --user daemon-reload
systemctl --user enable --now otsvetd.service otsvet-call.service
systemctl --user restart otsvetd.service otsvet-call.service
echo "Otsvet is installed. Open Otsvet on the phone, and Otsvet here to pair them (or: otsvetctl pair)"
# Sandboxed apps (a Flatpak browser) open links through the portal, which keeps its own choice per app: Otsvet there too.
if command -v flatpak >/dev/null; then
    flatpak permissions desktop-used-apps 2>/dev/null | awk '$2 ~ /^x-scheme-handler\/(tel|callto)$/ {print $2, $3}' |
        while read -r kind app; do flatpak permission-set desktop-used-apps "$kind" "$app" dev.otsvet.Call 3 3; done
fi
