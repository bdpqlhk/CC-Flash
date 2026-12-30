#!/usr/bin/env bash
# =====================================================================
# CC Flash · 共享能力包构建(路径 2 能力包懒加载)
# 构建 ccflash-engine → zstd -19 压缩 → 打印主 crate engine_pack.rs 需回填的
# size/sha256 常量片段(以及上传组件服务器用的文件名)。
#
# 用法:
#   scripts/engine-pack.sh <target-triple>     # 如 aarch64-apple-darwin
# 环境变量:
#   ENGINE_OUT_DIR  产物输出目录(默认 target/engine-pack/<triple>)
# =====================================================================
set -euo pipefail

TRIPLE="${1:?用法: $0 <target-triple>}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${ENGINE_OUT_DIR:-$ROOT/target/engine-pack/$TRIPLE}"
VERSION="$(cargo metadata --format-version 1 --no-deps --manifest-path src-tauri/Cargo.toml \
  | python3 -c 'import json,sys; ps=json.load(sys.stdin)["packages"]; print(next(p["version"] for p in ps if p["name"]=="wlan-flash-transfer-tauri"))')"

# 平段标识(与 src-tauri/src/engine_pack.rs 的 ENGINE_TARGET 字面量一一对应)
case "$TRIPLE" in
  aarch64-apple-darwin)  PLATFORM="darwin-aarch64" ;;
  x86_64-apple-darwin)   PLATFORM="darwin-x86_64" ;;
  x86_64-pc-windows-msvc) PLATFORM="windows-x86_64" ;;
  x86_64-unknown-linux-gnu) PLATFORM="linux-x86_64" ;;
  aarch64-unknown-linux-gnu) PLATFORM="linux-aarch64" ;;
  *) echo "未知 target: $TRIPLE" >&2; exit 1 ;;
esac

mkdir -p "$OUT_DIR"
echo "==> 构建 ccflash-engine ($TRIPLE)"
cargo build --release -p ccflash-engine --target "$TRIPLE"
case "$TRIPLE" in
  *windows*) BIN="$ROOT/target/$TRIPLE/release/ccflash-engine.exe" ;;
  *)         BIN="$ROOT/target/$TRIPLE/release/ccflash-engine" ;;
esac
[[ -f "$BIN" ]] || { echo "✘ 未找到 $BIN"; exit 1; }

BIN_BASENAME="ccflash-engine"
ZST="$OUT_DIR/engine-$VERSION-$PLATFORM.zst"
echo "==> 压缩 zstd -19 → $(basename "$ZST")"
# zstd 目录内打包需先归一: 单文件直接压缩即可(解压侧流式读)
zstd -19 -f -q "$BIN" -o "$ZST"

SIZE="$(stat -f%z "$ZST" 2>/dev/null || stat -c%s "$ZST")"
SHA="$(shasum -a 256 "$ZST" | awk '{print $1}')"

echo
echo "==> 引擎二进制: $(du -h "$BIN" | cut -f1)  能力包: $(du -h "$ZST" | cut -f1)"
echo "==> 组件服务器上传路径: desktop-engine/engine-$VERSION-$PLATFORM-<sha256 前 16 位>.zst(内容寻址, 见 engine-pack.yml)"
echo "==> 回填 src-tauri/src/engine_pack.rs (platform=$PLATFORM version=$VERSION):"
echo "   size:   $SIZE"
echo "   sha256: $SHA"
echo
echo "完成。上传: scp '$ZST' <user>@<server>:/srv/ccflash/components/desktop-engine/"
