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
# 杀掉全部旧实例(debug/release 应用 + vite): 旧实例进程存活会让新实例被
# single-instance 守卫直接退出(服务起不来), `open` 也只是唤起旧实例
pkill -f "CC-Flash.app/Contents/MacOS/CC-Flash" 2>/dev/null || true
pkill -f "CC Flash.app/Contents/MacOS/CC Flash" 2>/dev/null || true
pkill -f "CC Flash.app/Contents/MacOS/CC-Flash" 2>/dev/null || true
pkill -f "target/debug/CC-Flash" 2>/dev/null || true
pkill -f "target/release/CC-Flash" 2>/dev/null || true
for p in $(lsof -ti :5173 2>/dev/null); do kill "$p" 2>/dev/null || true; done
sleep 2
open "$APP"
# release .app 冷启动(LaunchServices 重启 + 自启扫描)可达 10s+: 轮询而非定长 sleep
ok=0
for i in $(seq 1 15); do
  if curl -s --noproxy '*' -m 3 http://127.0.0.1:1688/api/info 2>/dev/null | grep -q '"running":true'; then ok=1; break; fi
  sleep 2
done
if [ "$ok" = "1" ]; then
  echo "✔ release .app 启动且服务在跑"
else
  echo "✘ release .app 30s 内服务未就绪"
  exit 1
fi
