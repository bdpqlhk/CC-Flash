#!/usr/bin/env bash
# =====================================================================
# CC Flash · 本地 debug 包一键打包(独立 appId com.ccflash.debug + 4 段版本)
# 封装手工流程: D 角标图标切换 → CCFLASH_BUILD_VERSION 注入构建(全功能形态)
# → 图标还原。产物: target/debug/bundle/{macos,dmg}/
# api/info 版本 = CCFLASH_BUILD_VERSION(4 段); macOS bundleVersion =
# M.N.(P*100+B); Android versionCode = M*1e7+N*1e5+P*1e2+B。
# 未传参时默认 = 最新 tag 第四段 +1(v1.3.3.1 → 1.3.3.2)。
# 用法: bash scripts/build-debug.sh [X.Y.Z.W]
# =====================================================================
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

LATEST_TAG="$(git tag --sort=-v:refname | grep -E '^v[0-9]' | head -1)"
LATEST_BASE="${LATEST_TAG#v}"
if [[ "$LATEST_BASE" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  DEFAULT_VERSION="$(echo "$LATEST_BASE" | awk -F. '{$4+=1; print $1"."$2"."$3"."$4}')"
else
  DEFAULT_VERSION="$LATEST_BASE.1"
fi
VERSION="${1:-$DEFAULT_VERSION}"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "✘ 版本需为 X.Y.Z.W: $VERSION" >&2; exit 1; }
IFS=. read -r vM vN vP vB <<< "$VERSION"
BUNDLE_VER="$vM.$vN.$((10#$vP * 100 + 10#$vB))"
VCODE=$((10#$vM * 10000000 + 10#$vN * 100000 + 10#$vP * 100 + 10#$vB))
# 版本注入口径与官方发布同形: tauri.conf 顶层 version 缺省回退 Cargo(三段),
# 四段走 CCFLASH_BUILD_VERSION(api/info 与应用内展示); CFBundleVersion 用
# M.N.(P*100+B) 编码第四段; bundle 下不允许 version 字段(2026-12-25 实锤)
CONFIG_OVERRIDE="$(printf '{"identifier":"com.ccflash.debug","productName":"CC-Flash-debug","bundle":{"macOS":{"bundleVersion":"%s"},"android":{"versionCode":%d}}}' "$BUNDLE_VER" "$VCODE")"
echo "==> debug 包版本: $VERSION(versionCode=$VCODE, bundleVersion=$BUNDLE_VER)"

echo "==> ① D 角标图标切换"
restore_icons() {
  cd src-tauri && for f in 32x32.png 128x128.png 128x128@2x.png icon.icns icon.png; do
    [ -f "icons/$f.pre-dbg" ] && mv "icons/$f.pre-dbg" "icons/$f"
  done
  cd ..
}
restore_icons_on_death() {
  restore_icons
  echo "✘ 构建中断, 图标已还原" >&2
}
cd src-tauri
for f in 32x32.png 128x128.png 128x128@2x.png icon.icns; do
  cp "icons/$f" "icons/$f.pre-dbg" && cp "debug-icons/$f" "icons/$f"
done
cp icons/icon.png icons/icon.png.pre-dbg && cp debug-icons/512x512.png icons/icon.png
cd ..
trap restore_icons_on_death EXIT

echo "==> ② 构建(dist-full 全功能 + com.ccflash.debug + CCFLASH_BUILD_VERSION)"
set +e
CCFLASH_BUILD_VERSION="$VERSION" npm run tauri build -- --debug --features "dist-full" --config "$CONFIG_OVERRIDE" > /tmp/ccflash-debug-build.log 2>&1
RC=$?
set -e
grep -E '嵌入资源|Finished 2 bundles|error\[' /tmp/ccflash-debug-build.log | head -4

echo "==> ③ 还原图标"
cd src-tauri && for f in 32x32.png 128x128.png 128x128@2x.png icon.icns icon.png; do
  [ -f "icons/$f.pre-dbg" ] && mv "icons/$f.pre-dbg" "icons/$f"
done
cd ..

if [ "$RC" -ne 0 ]; then
  echo "✘ 构建失败(RC=$RC), 日志: /tmp/ccflash-debug-build.log" >&2
  exit "$RC"
fi
DMG="$(find target/debug/bundle/dmg -name '*.dmg' -newer scripts/build-debug.sh 2>/dev/null | head -1)"
if [ -n "$DMG" ]; then
  RENAMED="${DMG/_1.3.3_aarch64./_${VERSION}_aarch64.}"
  mv "$DMG" "$RENAMED" && DMG="$RENAMED"
  echo "✔ DMG: $DMG"
fi
echo "✔ 完成: target/debug/bundle/macos/CC-Flash-debug.app"
echo "✔ 记得冒烟: 启动 app → api/info 版本应为 $VERSION → 干净退出; 并同步 /Applications 副本"
