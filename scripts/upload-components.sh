#!/usr/bin/env bash
# =====================================================================
# CC Flash · 手机投屏组件上传
# 把构建出的组件 .zst 上传到组件仓库目录（静态文件分发）。
#
# 用法:
#   scripts/upload-components.sh <用户@服务器> [服务器组件目录]
#   默认目录: /srv/ccflash/components
#
# 组件来源: src-tauri/target/<profile>/build/wlan-flash-transfer-tauri-*/out/
#   （tauri build 后自动生成；上传前脚本会校验 4 个文件的 sha256 存在）
# =====================================================================
set -euo pipefail

HOST="${1:?用法: $0 <用户@服务器> [组件目录]}"
DEST="${2:-/srv/ccflash/components}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="$(ls -td "$ROOT"/src-tauri/target/debug/build/wlan-flash-transfer-tauri-*/out 2>/dev/null | head -1)"
[ -n "$OUT_DIR" ] || { echo "未找到构建产物目录，请先执行一次 tauri build"; exit 1; }

FILES=(harmony/hosscrcpy.pack.zst harmony/harmony-bridge.jar.zst harmony/harmony-video-bridge.zst harmony/unpack200-aarch64.zst harmony/unpack200-x86_64.zst)

echo "组件来源: $OUT_DIR"
echo "目标: $HOST:$DEST"
for rel in "${FILES[@]}"; do
  name="$(basename "$rel")"
  src="$OUT_DIR/$name"
  [ -f "$src" ] || { echo "✘ 缺少 $name（先 tauri build）"; exit 1; }
  sha_local="$(shasum -a 256 "$src" | awk '{print $1}')"
  echo "上传 $name ($(du -h "$src" | cut -f1)) sha256=${sha_local:0:12}…"
  ssh "$HOST" "mkdir -p '$DEST/harmony'"
  scp -q "$src" "$HOST:$DEST/harmony/$name"
  sha_remote="$(ssh "$HOST" "sha256sum '$DEST/harmony/$name'" | awk '{print $1}')"
  [ "$sha_local" = "$sha_remote" ] || { echo "✘ $name 远端校验不一致"; exit 1; }
  echo "  ✓ 已上传并校验"
done
echo "全部组件上传完成。服务器无需重启（静态分发即时生效）。"
