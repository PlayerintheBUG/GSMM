#!/bin/sh
# Crea GSMM.app e GSMM-macos.dmg da un binario gsmm (meglio se universale).
# Uso: packaging/macos/build-app.sh <binario-gsmm> <versione> <cartella-output>
set -eu
BIN=$1; VERSION=$2; OUT=$3
HERE=$(cd "$(dirname "$0")" && pwd)
APP="$OUT/GSMM.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
sed "s/@VERSION@/$VERSION/g" "$HERE/Info.plist" > "$APP/Contents/Info.plist"
install -m 755 "$HERE/launcher.sh" "$APP/Contents/MacOS/GSMM"
install -m 755 "$BIN" "$APP/Contents/Resources/gsmm"
install -m 644 "$HERE/../icons/gsmm.icns" "$APP/Contents/Resources/gsmm.icns"
# Firma ad-hoc: senza, macOS su Apple Silicon rifiuta di eseguire il binario
codesign --force --deep --sign - "$APP" || true

STAGE=$(mktemp -d)
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
rm -f "$OUT/GSMM-macos.dmg"
hdiutil create -volname "GSMM" -srcfolder "$STAGE" -ov -format UDZO "$OUT/GSMM-macos.dmg"
rm -rf "$STAGE"
echo "Creati: $APP e $OUT/GSMM-macos.dmg"
