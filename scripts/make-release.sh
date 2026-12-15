#!/bin/sh
# Builds the phone release tarball: ProxCtrl-Linux-<version>-aarch64-alpine.tar.gz
# (proxctrl, icon, desktop entry, install.sh).
set -eu
cd "$(dirname "$0")/.."
V=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
sh scripts/build-phone.sh --release
R=target/release-pkg/ProxCtrl-Linux-$V-aarch64-alpine
rm -rf "$R"; mkdir -p "$R"
cp target/aarch64-unknown-linux-musl/release/proxctrl "$R/"
cp data/com.vknxworks.ProxCtrl.desktop data/com.vknxworks.ProxCtrl.metainfo.xml data/icons/com.vknxworks.ProxCtrl.png LICENSE "$R/"
cat > "$R/install.sh" <<'INST'
#!/bin/sh
# Installs ProxCtrl for the current user (no root). Run on the phone:  sh install.sh
# Needs: gtk4.0 libadwaita gnome-keyring vte3-gtk4 (the terminal for consoles)
#   sudo apk add gtk4.0 libadwaita gnome-keyring vte3-gtk4
set -eu
cd "$(dirname "$0")"
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
install -m 755 proxctrl ~/.local/bin/
sed "s#^Exec=proxctrl#Exec=$HOME/.local/bin/proxctrl#" com.vknxworks.ProxCtrl.desktop > ~/.local/share/applications/com.vknxworks.ProxCtrl.desktop
install -m 644 com.vknxworks.ProxCtrl.png ~/.local/share/icons/hicolor/256x256/apps/
pkill -x proxctrl 2>/dev/null || true
gtk4-update-icon-cache -q -t -f ~/.local/share/icons/hicolor 2>/dev/null || true
update-desktop-database -q ~/.local/share/applications 2>/dev/null || true
for m in x-scheme-handler/proxctrl; do xdg-mime default com.vknxworks.ProxCtrl.desktop $m 2>/dev/null || true; done
echo "ProxCtrl installed. Open it from the app grid."
INST
chmod +x "$R/install.sh"
tar -czf "$R.tar.gz" -C target/release-pkg "$(basename "$R")"
sha256sum "$R.tar.gz" | sed 's# .*/#  #' > "$R.tar.gz.sha256"
echo "$R.tar.gz"
