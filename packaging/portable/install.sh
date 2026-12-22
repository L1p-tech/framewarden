#!/bin/sh
# Installs Framewarden for the current user, no root needed.
# Run "./install.sh --uninstall" to remove it again; settings are kept.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
app="$data/framewarden/app"
bin="$HOME/.local/bin"

if [ "${1:-}" = "--uninstall" ]; then
    rm -rf "$app"
    rm -f "$bin/framewarden" \
        "$data/applications/framewarden.desktop" \
        "$data/icons/hicolor/scalable/apps/framewarden.svg" \
        "$data/icons/hicolor/256x256/apps/framewarden.png" \
        "$data/vulkan/implicit_layer.d/framewarden_layer.json" \
        "$data/vulkan/implicit_layer.d/framewarden_layer_x86.json" \
        "$data/kglobalaccel/framewarden.desktop"
    echo "Framewarden removed. Settings in ${XDG_CONFIG_HOME:-$HOME/.config}/framewarden were kept."
    exit 0
fi

install -Dm755 "$here/framewarden" "$app/framewarden"
install -Dm755 "$here/libframewarden_layer.so" "$app/libframewarden_layer.so"
install -Dm755 "$here/lib32/libframewarden_layer.so" "$app/lib32/libframewarden_layer.so"
install -Dm644 "$here/framewarden.svg" "$data/icons/hicolor/scalable/apps/framewarden.svg"
install -Dm644 "$here/framewarden.png" "$data/icons/hicolor/256x256/apps/framewarden.png"
mkdir -p "$data/applications" "$bin"
exec_bin="$app/framewarden"
case "$exec_bin" in
    *" "*) exec_bin="\"$exec_bin\"" ;;
esac
EXEC_BIN="$exec_bin" awk 'index($0, "Exec=framewarden") == 1 { $0 = "Exec=" ENVIRON["EXEC_BIN"] substr($0, 17) } { print }' \
    "$here/framewarden.desktop" > "$data/applications/framewarden.desktop"
ln -sf "$app/framewarden" "$bin/framewarden"
"$app/framewarden" --install

echo "Framewarden installed to $app."
echo "In Steam, set a game's launch options to: FRAMEWARDEN=1 %command%"
