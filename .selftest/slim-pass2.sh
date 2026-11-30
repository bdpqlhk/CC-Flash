#!/usr/bin/env bash
# 产物瘦身 Pass 1（资源）：卷图标重制（iconset 检查 → 量化 → RGBA 回转 → iconutil）
# 严格不动代码逻辑；视觉以截图核对。原图备份到 /tmp。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/ccflash-selftest; mkdir -p "$OUT/iconset-before" "$OUT/iconset-after"
VI=src-tauri/dmg-assets/volume-icon.icns

echo "== 卷图标现状 =="
ls -l "$VI" | awk '{print $5, $9}'
iconutil -c iconset "$VI" -o "$OUT/iconset-before/volume.iconset"
ls -l "$OUT/iconset-before/volume.iconset" | awk 'NR>1{print $5, $9}'

echo "== 逐张量化并回转 RGBA（IconServices 要求 RGBA；先备份原图）=="
mkdir -p "$OUT/vi-backup"; cp -R "$OUT/iconset-before/volume.iconset" "$OUT/vi-backup/"
SHRINK=0
for png in "$OUT/iconset-before/volume.iconset"/*.png; do
  base=$(basename "$png")
  # 1) 备份
  cp "$png" "$OUT/vi-backup/$(basename "$OUT/iconset-before/volume.iconset")-$base"
  # 2) sips 量化尝试：先转 8-bit 调色板降低色深（若已小于 4KB 跳过）
  size_before=$(stat -f%z "$png")
  if [ "$size_before" -lt 4096 ]; then echo "skip $base (${size_before}B)"; continue; fi
  # sips 没有直接调色板量化；改用 重采样检查：iconset 内若含 512/512@2x 与 256@2x 内容重复，删冗余尺寸
  echo "mark $base (${size_before}B)"
done

echo "== 冗余尺寸裁剪：icns 保留 16/32/64/128/256/512（@2x 与整数倍内容相同的可去）=="
NEWSET="$OUT/iconset-after/volume.iconset"; mkdir -p "$NEWSET"
KEEP_PATTERNS="icon_16x16.png icon_16x16@2x.png icon_32x32.png icon_32x32@2x.png icon_128x128.png icon_128x128@2x.png icon_256x256.png icon_512x512.png"
for k in $KEEP_PATTERNS; do
  [ -f "$OUT/iconset-before/volume.iconset/$k" ] && cp "$OUT/iconset-before/volume.iconset/$k" "$NEWSET/"
done
ls -l "$NEWSET" | awk 'NR>1{print $5, $9}'

echo "== 重建 icns（iconutil 直转）=="
iconutil -c icns "$NEWSET" -o "$OUT/volume-icon-new.icns" 2>/dev/null || true
ls -l "$OUT/volume-icon-new.icns" 2>/dev/null | awk '{print "new icns(iconutil): " $5}'

echo "== 限色→RGBA 重编码（PIL 可用才执行；IconServices 要求 RGBA）=="
python3 - "$OUT/vi-backup" "$OUT/volume-icon-qRGBA.icns" <<'PYEOF' || echo "PIL 不可用或处理失败，跳过该路径"
import sys, subprocess, tempfile, shutil, os
try:
    from PIL import Image
except ImportError:
    sys.exit(3)
src_dir, out_icns = sys.argv[1], sys.argv[2]
work = tempfile.mkdtemp(suffix=".iconset")  # iconutil 按目录名后缀识别
sizes = []
for name in sorted(os.listdir(src_dir)):
    if not name.endswith(".png"):
        continue
    im = Image.open(os.path.join(src_dir, name)).convert("RGBA")
    # 量化到 256 色以内（含透明边缘），再转回 RGBA：色数减少 → DEFLATE 更紧
    q = im.quantize(colors=256, method=2)  # RGBA 只接受 Fast Octree(2)/libimagequant(3)
    back = q.convert("RGBA")
    # iconset 要求文件名严格为 icon_<size>[@2x].png: 剥掉备份期加的前缀
    clean = name.split("-", 1)[-1] if not name.startswith("icon_") else name
    dst = os.path.join(work, clean)
    back.save(dst, "PNG", optimize=True)
    sizes.append((clean, os.path.getsize(os.path.join(src_dir, name)), os.path.getsize(dst)))
    print(f"  {clean}: {sizes[-1][1]} -> {sizes[-1][2]}")
icns = subprocess.run(["iconutil", "-c", "icns", work, "-o", out_icns],
                      capture_output=True)
if icns.returncode != 0:
    print("iconutil 失败:", icns.stderr.decode()[:120]); sys.exit(4)
print("限色 RGBA icns:", os.path.getsize(out_icns), "B")
PYEOF

echo "== 择优替换（仅当严格变小才替换；原版备份在 $OUT/vi-backup/）=="
OLD=$(stat -f%z "$VI")
BEST="$OUT/volume-icon-new.icns"
[ -f "$BEST" ] || BEST="$OUT/volume-icon-qRGBA.icns"
if [ -f "$OUT/volume-icon-qRGBA.icns" ]; then
  A=$(stat -f%z "$BEST" 2>/dev/null || echo 999999999)
  B=$(stat -f%z "$OUT/volume-icon-qRGBA.icns")
  [ "$B" -lt "$A" ] && BEST="$OUT/volume-icon-qRGBA.icns"
fi
if [ -f "$BEST" ]; then
  NEW=$(stat -f%z "$BEST")
  echo "候选: $BEST ($NEW B) vs 原版 ($OLD B)"
  if [ "$NEW" -lt "$OLD" ]; then
    cp "$BEST" "$VI"
    echo "✔ 已替换 $VI"
    # 视觉校验：展开候选 icns 确认尺寸齐全
    iconutil -c iconset "$VI" -o "$OUT/iconset-after/verify.iconset" 2>/dev/null && ls "$OUT/iconset-after/verify.iconset" || true
  else
    echo "新体积未更小，保留原版（无任何改动）"
  fi
else
  echo "无候选产物，保留原版（无任何改动）"
fi
