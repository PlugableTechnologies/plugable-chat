#!/bin/bash
# Stage in a separate directory. Release signing is confined to the protected workflow.
set -euo pipefail
app=${1:?path to the built Tauri app}
products=${2:?Xcode Release products directory}
dest=${3:?unused destination ending in .app}
[[ "$dest" == *.app && ! -e "$dest" && -x "$products/PlugableMLX" ]]
ditto "$app" "$dest"
worker="$dest/Contents/MacOS/PlugableMLX"
cp "$products/PlugableMLX" "$worker"
for bundle in mlx-swift_Cmlx swift-transformers_Hub swift-crypto_Crypto; do
    ditto "$products/$bundle.bundle" "$dest/Contents/Resources/$bundle.bundle"
done
test -s "$dest/Contents/Resources/mlx-swift_Cmlx.bundle/Contents/Resources/default.metallib"
if [[ "${4:-}" == --stage-only ]]; then exit 0; fi
codesign --force --sign - "$worker"
codesign --force --sign - --entitlements "$(dirname "$0")/../src-tauri/entitlements.plist" "$dest"
codesign --verify --deep --strict "$dest"
shasum -a 256 "$worker" "$dest/Contents/MacOS/plugable-chat" \
    "$dest/Contents/Resources/mlx-swift_Cmlx.bundle/Contents/Resources/default.metallib"
