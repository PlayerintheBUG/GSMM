#!/bin/sh
# Avviatore di GSMM.app: apre il pannello GSMM in una finestra del Terminale,
# come se l'avessi lanciato a mano con `gsmm`.
HERE=$(cd "$(dirname "$0")" && pwd)
exec open -a Terminal "$HERE/../Resources/gsmm"
