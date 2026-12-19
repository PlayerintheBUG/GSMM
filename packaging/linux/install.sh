#!/bin/sh
# Installa GSMM per l'utente corrente (nessun sudo richiesto):
#   binario   -> ~/.local/bin/gsmm
#   icona     -> ~/.local/share/icons/hicolor/256x256/apps/gsmm.png
#   menu app  -> ~/.local/share/applications/gsmm.desktop
# Uso: ./install.sh            (dalla cartella estratta)
#      ./install.sh --uninstall
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor/256x256/apps"
SVG_DIR="$DATA_DIR/icons/hicolor/scalable/apps"

refresh() {
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true
}

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BIN_DIR/gsmm" "$APP_DIR/gsmm.desktop" "$ICON_DIR/gsmm.png" "$SVG_DIR/gsmm.svg"
    refresh
    echo "GSMM rimosso. I tuoi server e ~/.config/gsmm NON sono stati toccati."
    exit 0
fi

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR" "$SVG_DIR"
install -m 755 "$HERE/gsmm" "$BIN_DIR/gsmm"
install -m 644 "$HERE/gsmm.png" "$ICON_DIR/gsmm.png"
[ -f "$HERE/gsmm.svg" ] && install -m 644 "$HERE/gsmm.svg" "$SVG_DIR/gsmm.svg"
# Percorso assoluto: il menu delle applicazioni non sempre ha ~/.local/bin nel PATH
sed "s|^Exec=gsmm |Exec=\"$BIN_DIR/gsmm\" |" "$HERE/gsmm.desktop" > "$APP_DIR/gsmm.desktop"
chmod 644 "$APP_DIR/gsmm.desktop"
refresh

echo "✓ GSMM installato."
echo "  • Cercalo nel menu delle applicazioni come \"GSMM\": si apre in un terminale."
echo "  • Oppure scrivi 'gsmm' in un terminale."
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "  ⚠ $BIN_DIR non è nel PATH: aggiungi questa riga a ~/.profile e riapri la sessione:"
       echo "      export PATH=\"$BIN_DIR:\$PATH\"" ;;
esac
