#!/usr/bin/env bash
# =====================================================================
# CC Flash · 手机投屏组件上传（scp 手动通道，仅限私有服务器自用）
#
# 官方分发通道是 Gitee ccflash-components 仓库（engine-pack.yml 自动推送
# desktop-engine/，组件下载端 component_store.rs 按该仓库拉取）——
# 用户端不会访问任何自建服务器; 本脚本只用于往自有服务器补充静态组件。
#
# 用法:
#   scripts/upload-components.sh <用户@服务器> [服务器组件目录]
#   默认目录: /srv/ccflash/components
#
# 组件来源: target/<profile>/build/wlan-flash-transfer-tauri-*/out/
#   （tauri build 后自动生成；上传前脚本会校验 4 个文件的 sha256 存在）
# =====================================================================
set -euo pipefail

# 远端路径安全引用: DEST 含单引号时仍安全(12-27 深检 L-scp)
sh_quote() { printf "'%s'" "${1//\'/\\\'}"; }

HOST="${1:?用法: $0 <用户@服务器> [组件目录]}"
DEST="${2:-/srv/ccflash/components}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="$(ls -td "$ROOT"/target/debug/build/wlan-flash-transfer-tauri-*/out 2>/dev/null | head -1)"
[ -n "$OUT_DIR" ] || { echo "未找到构建产物目录，请先执行一次 tauri build"; exit 1; }

# harmony-video-bridge.zst 已随视频桥 Rust 化退役, 不再分发
FILES=(harmony/hosscrcpy.pack.zst harmony/harmony-bridge.jar.zst harmony/unpack200-aarch64.zst harmony/unpack200-x86_64.zst)

# 共享能力包(路径 2 能力包懒加载): 引擎 zst 放 target/engine-pack/<triple>/
# (scripts/engine-pack.sh 产出), 按实际产出的平台文件上传。
ENGINE_DIR="$ROOT/target/engine-pack"
shopt -s nullglob
ENGINE_FILES=()
for f in "$ENGINE_DIR"/*/*.zst; do
  ENGINE_FILES+=("desktop-engine/$(basename "$f"):$f")
done
shopt -u nullglob

echo "组件来源: $OUT_DIR (引擎包: $ENGINE_DIR)"
echo "目标: $HOST:$DEST"

# 引擎能力包(存在才传; mkdir desktop-engine)
for entry in "${ENGINE_FILES[@]:-}"; do
  [ -n "$entry" ] || continue
  rel="${entry%%:*}"; src="${entry#*:}"
  name="$(basename "$rel")"
  sha_local="$(shasum -a 256 "$src" | awk '{print $1}')"
  echo "上传 $name ($(du -h "$src" | cut -f1)) sha256=${sha_local:0:12}…"
  ssh "$HOST" "mkdir -p $(sh_quote "$DEST/desktop-engine")"
  scp -q "$src" "$HOST:$(sh_quote "$DEST/desktop-engine/$name")"
  sha_remote="$(ssh "$HOST" "sha256sum $(sh_quote "$DEST/desktop-engine/$name")" | awk '{print $1}')"
  [ "$sha_local" = "$sha_remote" ] || { echo "✘ $name 远端校验不一致"; exit 1; }
  echo "  ✓ 已上传并校验"
done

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
