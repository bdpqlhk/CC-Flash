#!/usr/bin/env bash
# Verify the delivered image, not the staging .app or an earlier conversion.
set -euo pipefail
cd "$(dirname "$0")/.."
dmg=${1:?expected a DMG path}
hdiutil verify "$dmg" >/dev/null
mnt=$(hdiutil attach -readonly -nobrowse -plist "$dmg" | python3 -c '
import plistlib, sys
mount, = [e["mount-point"] for e in plistlib.loads(sys.stdin.buffer.read())["system-entities"] if "mount-point" in e]
print(mount)')
trap 'hdiutil detach "$mnt" -force >/dev/null' EXIT
trap 'exit 1' HUP INT TERM
app="$mnt/CC Flash.app"
[[ -d "$app" && ! -L "$app" && -x "$app/Contents/MacOS/CC Flash" ]]
[[ -L "$mnt/Applications" && "$(readlink "$mnt/Applications")" == /Applications ]]
for f in ".DS_Store" ".background/background.png" ".VolumeIcon.icns" "应用程序打不开怎么办.rtf"; do
  [[ -f "$mnt/$f" && ! -L "$mnt/$f" && -s "$mnt/$f" ]] || { echo "Invalid DMG entry: $f" >&2; exit 1; }
done
# 安装窗布局: macOS 15 Finder 不再持久化视图设置, 由 rebuild-dmg.sh 直接写
# .DS_Store; 空壳(6KB)说明布局丢失, 打开会是默认窗口, 必须拦下。
dssize=$(stat -f%z "$mnt/.DS_Store" 2>/dev/null || echo 0)
[[ "$dssize" -gt 8000 ]] || { echo "Invalid DMG: .DS_Store layout missing ($dssize bytes)" >&2; exit 1; }
# 安装窗资源：卷根和帮助文档都必须有自定义图标位，否则 Finder 会显示通用磁盘/文档图标。
# 只检查文件存在不够 —— .VolumeIcon.icns 存在但卷根没有 C 位时图标不会生效。
volflags="$(GetFileInfo -a "$mnt" 2>/dev/null || true)"
[[ "$volflags" == *C* ]] || { echo "Invalid DMG: volume custom icon bit missing ($volflags)" >&2; exit 1; }
docflags="$(GetFileInfo -a "$mnt/应用程序打不开怎么办.rtf" 2>/dev/null || true)"
[[ "$docflags" == *C* ]] || { echo "Invalid DMG: doc custom icon bit missing ($docflags)" >&2; exit 1; }
plist="$app/Contents/Info.plist"
base=$(node -p "require('./package.json').version")
build=$(node -p "require('./src-tauri/tauri.conf.json').bundle.macOS.bundleVersion")
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")" == "$base" &&
   "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$plist")" == "$build" ]] ||
  { echo "Expected $base ($build) inside $dmg" >&2; exit 1; }
if [[ "${VERIFY_DMG_APP_SIGNATURE:-0}" == 1 ]]; then
  codesign --verify --deep --strict "$app"
fi
hdiutil detach "$mnt" >/dev/null
trap - EXIT
echo "Verified DMG and bundled app $base ($build): $dmg"
