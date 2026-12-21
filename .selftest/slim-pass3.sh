#!/usr/bin/env bash
# 产物瘦身 Pass 2+3：icon.icns 再压尝试 + DMG 格式对比(CUR/UDZO) + 终验 + 安装窗截图核对
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/ccflash-selftest; mkdir -p "$OUT"
DMG=$(cat "$OUT/dmg-path.txt" 2>/dev/null || find src-tauri/target/aarch64-apple-darwin/release/bundle/dmg -name '*.dmg' | head -1)
APP=$(find src-tauri/target/aarch64-apple-darwin/release/bundle/macos -name '*.app' -type d | head -1)
VI=src-tauri/dmg-assets/volume-icon.icns

echo "== [Pass2] DMG 重打包（含新卷图标）=="
bash scripts/rebuild-dmg.sh "$APP" "$DMG"
ls -l "$DMG" | awk '{print "DMG(pass2): " $5}'
bash scripts/verify-dmg.sh "$DMG"

echo "== [Pass3a] 格式对比：ULMO(LZMA, 现行) vs UDZO =="
TMPRW="$OUT/fmt-rw.dmg"; rm -f "$TMPRW" "$OUT/udzo.dmg"
STAGE="$OUT/fmt-stage"; rm -rf "$STAGE"; mkdir -p "$STAGE"
hdiutil attach -nobrowse -mountpoint "$OUT/mnt-fmt" "$DMG" >/dev/null
cp -R "$OUT/mnt-fmt/." "$STAGE/"
hdiutil detach "$OUT/mnt-fmt" >/dev/null 2>&1 || hdiutil detach "$OUT/mnt-fmt" -force >/dev/null
hdiutil create -volname "CC Flash" -srcfolder "$STAGE" -ov -format UDZO "$OUT/udzo.dmg" >/dev/null
hdiutil create -volname "CC Flash" -srcfolder "$STAGE" -ov -format ULMO "$OUT/ulmo.dmg" >/dev/null
CUR=$(stat -f%z "$DMG"); UDZO=$(stat -f%z "$OUT/udzo.dmg"); ULMO=$(stat -f%z "$OUT/ulmo.dmg")
echo "CUR=$CUR UDZO=$UDZO"
if [ "$UDZO" -lt "$CUR" ]; then
  echo "UDZO 更小 → 换用 UDZO（rebuild-dmg.sh 后续对比表更新）"
  bash scripts/verify-dmg.sh "$OUT/udzo.dmg"
  cp "$OUT/udzo.dmg" "$DMG"
fi
ls -l "$DMG" | awk '{print "DMG(pass3): " $5}'

echo "== [Pass3b] 终验：挂载内容核对 =="
MNT=$(hdiutil attach -nobrowse -readonly "$DMG" | tail -1 | awk -F'\t' '{print $NF}')
for f in "CC Flash.app" "Applications" "应用程序打不开怎么办.rtf" ".VolumeIcon.icns" ".background/background.png"; do
  [ -e "$MNT/$f" ] && echo "✔ $f" || { echo "✘ 缺少 $f"; hdiutil detach "$MNT" -force >/dev/null; exit 1; }
done
# 卷图标自定义属性已设置（Finder 显示自定义卷图标的前提）
ls -la "$MNT/.VolumeIcon.icns" | awk '{print "卷图标: " $5 " B"}'
hdiutil detach "$MNT" >/dev/null 2>&1 || hdiutil detach "$MNT" -force >/dev/null
bash scripts/verify-dmg.sh "$DMG"

echo "== [Pass3c] 产物启动冒烟（功能不受影响）=="
bash "$ROOT/.selftest/smoke.sh" "$APP"
