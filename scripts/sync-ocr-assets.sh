#!/usr/bin/env bash
# 同步 OCR 静态资产到 public/(tesseract.js 升级时跑一次; 数据包走 npm 镜像)
# 产物: public/tesseract/worker.min.js + core 两个变体 + public/tessdata/{chi_sim,eng}.traineddata.gz
# 这些文件按需加载(不进 JS 主包), 局域网离线可用; 首次使用后由 IndexedDB 缓存语言包。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

mkdir -p public/tesseract/core public/tessdata
cp node_modules/tesseract.js/dist/worker.min.js public/tesseract/worker.min.js
cp node_modules/tesseract.js-core/tesseract-core-relaxedsimd-lstm.wasm.js \
   node_modules/tesseract.js-core/tesseract-core-simd-lstm.wasm.js \
   node_modules/tesseract.js-core/tesseract-core-lstm.wasm.js \
   public/tesseract/core/

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
( cd "$WORK" && npm pack --silent @tesseract.js-data/chi_sim @tesseract.js-data/eng >/dev/null \
  && for f in *.tgz; do tar xzf "$f" -C "${f%.tgz}"; done )
# 逐包独立子目录解包: 两个 tgz 同名目录(package/)覆盖式合并会在包布局变化时静默产错包
for lang in chi_sim eng; do
  src=$(find "$WORK" -path "*4.0.0_best_int/${lang}.traineddata.gz" | head -1)
  [ -n "$src" ] || { echo "✘ 未找到 ${lang}.traineddata.gz" >&2; exit 1; }
  cp "$src" "public/tessdata/${lang}.traineddata.gz"
done

echo "OCR 资产已同步:"
du -sh public/tessdata public/tesseract | sed 's/^/  /'
