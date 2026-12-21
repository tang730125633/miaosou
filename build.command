#!/bin/zsh
set -euo pipefail

project_dir="${0:A:h}"
mkdir -p "$project_dir/dist"
# Build in a fresh directory: older generated media may have been moved to symlinks.
build_dir="$(mktemp -d "$project_dir/dist/build.XXXXXX")"
app_dir="$build_dir/秒搜.app"
icon_source="$project_dir/assets/app-icon.svg"
iconset_dir="$build_dir/AppIcon.iconset"

mkdir -p "$app_dir/Contents/MacOS"
mkdir -p "$app_dir/Contents/Resources"
mkdir -p "$iconset_dir"
render_icon() {
  /usr/bin/sips -z "$2" "$2" -s format png "$icon_source" --out "$iconset_dir/$1" >/dev/null
}
if [[ -f "$icon_source" ]] && /usr/bin/sips -z 16 16 -s format png "$icon_source" --out "$iconset_dir/icon_16x16.png" >/dev/null 2>&1; then
render_icon icon_16x16@2x.png 32
render_icon icon_32x32.png 32
render_icon icon_32x32@2x.png 64
render_icon icon_128x128.png 128
render_icon icon_128x128@2x.png 256
render_icon icon_256x256.png 256
render_icon icon_256x256@2x.png 512
render_icon icon_512x512.png 512
render_icon icon_512x512@2x.png 1024
/usr/bin/iconutil -c icns "$iconset_dir" -o "$app_dir/Contents/Resources/AppIcon.icns"
else
  # Keep the existing app icon when the external SVG symlink is unavailable.
  /usr/bin/ditto "$project_dir/assets/AppIcon.icns" "$app_dir/Contents/Resources/AppIcon.icns"
fi
/bin/sh "$project_dir/macOS/prepare-core.sh"
/usr/bin/swift build --package-path "$project_dir" -c release --product Miaosou --jobs 2
/usr/bin/ditto "$project_dir/.build/release/Miaosou" "$app_dir/Contents/MacOS/秒搜"
/usr/bin/plutil -lint "$project_dir/Info.plist"
/usr/bin/ditto "$project_dir/Info.plist" "$app_dir/Contents/Info.plist"
/usr/bin/ditto "$project_dir/bookmarks.json" "$app_dir/Contents/Resources/bookmarks.json"
/usr/bin/ditto "$project_dir/THIRD_PARTY_NOTICES.txt" "$app_dir/Contents/Resources/THIRD_PARTY_NOTICES.txt"
/usr/bin/ditto "$project_dir/vendor/OilFind/LICENSE" "$app_dir/Contents/Resources/OilFind-LICENSE.txt"
/usr/bin/ditto "$project_dir/vendor/OilFind/PROVENANCE.md" "$app_dir/Contents/Resources/OilFind-PROVENANCE.md"
# 固定签名身份：优先用 Apple Development 证书（权限不随重编译失效），没有则回退临时签名
/usr/bin/codesign --force --deep --sign "Apple Development" "$app_dir" 2>/dev/null || /usr/bin/codesign --force --deep --sign - "$app_dir"
if [[ "${1:-}" == "--headless-build" ]]; then
  "$app_dir/Contents/MacOS/秒搜" --headless-self-check
else
  "$app_dir/Contents/MacOS/秒搜" --self-check
fi
"$app_dir/Contents/MacOS/秒搜" --topic-self-check
/usr/bin/codesign --verify --deep --strict "$app_dir"
if [[ -e "$project_dir/dist/秒搜.app" ]]; then
  /bin/mv "$project_dir/dist/秒搜.app" "$build_dir/previous.app"
fi
/bin/mv "$app_dir" "$project_dir/dist/秒搜.app"
app_dir="$project_dir/dist/秒搜.app"
if [[ "${1:-}" == "--headless-build" ]]; then
  echo "无界面构建完成，未测试系统剪贴板或安装：$app_dir"
  exit 0
fi
if [[ "${1:-}" == "--build-only" ]]; then
  echo "秒搜已构建并通过自检：$app_dir"
  exit 0
fi
/usr/bin/pkill -x "秒搜" 2>/dev/null || true
for _ in {1..30}; do
  /usr/bin/pgrep -x "秒搜" >/dev/null || break
  /bin/sleep 0.1
done
/usr/bin/ditto "$app_dir" "/Applications/秒搜.app"
/usr/bin/osascript -e 'tell application "System Events" to if name of every login item does not contain "秒搜" then make login item at end with properties {name:"秒搜", path:"/Applications/秒搜.app", hidden:true}'
/usr/bin/open -n "/Applications/秒搜.app"

echo "秒搜已安装到 /Applications/秒搜.app"
