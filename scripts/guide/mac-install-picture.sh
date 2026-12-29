#!/usr/bin/env bash
# Photograph the Mac disk image's window for the guides: mac-install-picture.sh <plugable-chat.app> <out-dir>
# The image is made the way release.yml makes it. The sidebar and toolbar are hidden so the picture holds nothing of the
# person whose Mac this is.
set -euo pipefail
app="$1"; out="$2"; work=$(mktemp -d); vol="Plugable Chat"
test ! -e "/Volumes/$vol" || { echo "a volume named $vol is already open" >&2; exit 1; }
trap 'hdiutil detach -quiet "/Volumes/$vol" || true' EXIT
mkdir "$work/image"; ditto "$app" "$work/image/plugable-chat.app"; ln -s /Applications "$work/image/Applications"
hdiutil create -quiet -volname "$vol" -srcfolder "$work/image" -format UDZO "$work/image.dmg"
hdiutil attach -quiet -noautoopen "$work/image.dmg"
id=$(osascript - "$vol" <<'AS'
on run argv
  tell application "Finder"
    set w to make new Finder window to disk (item 1 of argv)
    set toolbar visible of w to false
    set current view of w to icon view
    set icon size of icon view options of w to 96
    set bounds of w to {120, 120, 660, 360}
    activate
    delay 2
    return id of w
  end tell
end run
AS
)
screencapture -x -o -l"$id" "$out/mac-install.png"
osascript -e "tell application \"Finder\" to close window id $id"
echo '{"id":"mac-install","platform":"mac","marks":[]}' > "$out/mac-install.json"
echo "took mac-install"
