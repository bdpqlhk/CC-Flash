#!/usr/bin/env bash
# 产物瘦身 Pass 1：release 基线构建 + 自定义安装窗 DMG + 体积清单
# （不改任何代码逻辑；只构建与测量）
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/ccflash-selftest
mkdir -p "$OUT"

echo "== [P0] release 构建（增量）=="
npm run build
# 方案A 后 default=精简: 自测/瘦身基线必须是全功能形态, 否则 iPhone/鸿蒙组件
# 被门控剔除、体积基线失真(2026-12-16 实测 4.9M 精简假基线)
npx tauri build --target aarch64-apple-darwin --features share-v6,phone-mirror,mirror-harmony,mirror-airplay 2>&1 | tail -4

APP=$(find src-tauri/target/aarch64-apple-darwin/release/bundle/macos -name '*.app' -type d 2>/dev/null | head -1)
DMG=$(find src-tauri/target/aarch64-apple-darwin/release/bundle/dmg -name '*.dmg' -type f 2>/dev/null | head -1)
[ -n "$APP" ] && [ -n "$DMG" ] || { echo "✘ 未找到构建产物"; exit 1; }

echo "== [P0] 自定义安装窗重建 =="
bash scripts/rebuild-dmg.sh "$APP" "$DMG"

echo "== [P0] 基线体积 =="
ls -l "$DMG" | awk '{print "DMG: " $5}'
du -sk "$APP" | awk '{print "APP dir: " $1 " KB"}'
ls -l src-tauri/dmg-assets/*.icns src-tauri/dmg-assets/background.png src-tauri/icons/icon.icns "$APP/Contents/Resources/icon.icns" 2>/dev/null | awk '{print $5, $9}'
ls -l src-tauri/target/aarch64-apple-darwin/release/CC-Flash | awk '{print "binary: " $5}'
bash scripts/verify-dmg.sh "$DMG"
echo "$DMG" > "$OUT/dmg-path.txt"
