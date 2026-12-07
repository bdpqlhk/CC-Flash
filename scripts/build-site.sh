#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/.site-build/ccflashv5"

rm -rf "$OUT"
mkdir -p "$OUT/assets" "$OUT/public"

cp -R "$ROOT/docs/site/." "$OUT/"
cp -R "$ROOT/docs/assets/." "$OUT/assets/"
# 品牌图标按前缀 glob 拷贝: 图标换代(新日期文件名)后无需改本脚本
# (manifest/页面引用的文件名不变, 新增日期名的图标自动带上)
for f in "$ROOT"/public/logo-*.png "$ROOT"/public/icon-192-*.png "$ROOT"/public/icon-512-*.png; do
  # 文件缺失(glob 无匹配/换名过渡期)跳过; cp 真实失败(磁盘满/权限)仍要中止构建
  if [ -f "$f" ]; then cp "$f" "$OUT/public/$(basename "$f")"; fi
done
cp "$OUT/官网页面.html" "$OUT/index.html"

# Root-level pages are copied from docs/site and need the repository-only ".." removed.
# Nested pages such as game/index.html intentionally keep "../assets" paths.
for file in \
  "$OUT/index.html" \
  "$OUT/官网页面.html" \
  "$OUT/软件使用说明.html" \
  "$OUT/ccflash-site.css"; do
  perl -pi -e 's@\.\./\.\./public/@public/@g; s@\.\./assets/@assets/@g' "$file"
done

touch "$OUT/.nojekyll"

printf 'Built: %s\n' "$OUT"
