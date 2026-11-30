#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/.site-build/ccflashv5"

node "$ROOT/scripts/build-game-singlefile.mjs"

rm -rf "$OUT"
mkdir -p "$OUT/assets" "$OUT/public"

cp -R "$ROOT/docs/site/." "$OUT/"
cp -R "$ROOT/docs/assets/." "$OUT/assets/"
cp "$ROOT/public/logo.png" "$OUT/public/logo.png"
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
