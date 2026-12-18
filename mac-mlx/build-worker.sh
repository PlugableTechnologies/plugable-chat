#!/bin/bash
set -euo pipefail
test "$(uname -m)" = arm64
xcrun metal --version || xcodebuild -downloadComponent MetalToolchain
derived=${1:?absolute Xcode derived data path}
(
  cd mac-mlx
  swift package --force-resolved-versions resolve
  xcodebuild -scheme PlugableMLX -configuration Release \
    -destination platform=macOS,arch=arm64 -derivedDataPath "$derived" \
    -clonedSourcePackagesDirPath "$PWD/.build" -disableAutomaticPackageResolution -skipPackageUpdates
)
git diff --exit-code -- mac-mlx/Package.resolved
