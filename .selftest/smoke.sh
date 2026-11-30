#!/usr/bin/env bash
# 冒烟：清全部旧实例 → 启动指定 .app（缺省为 aarch64 release 产物）→ 轮询 1688 就绪
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
APP="${1:-src-tauri/target/aarch64-apple-darwin/release/bundle/macos/CC-Flash.app}"
[ -d "$APP" ] || { echo "✘ 找不到 $APP"; exit 1; }
pkill -f "CC-Flash.app/Contents/MacOS/CC-Flash" 2>/dev/null || true
pkill -f "CC Flash.app/Contents/MacOS/CC Flash" 2>/dev/null || true
pkill -f "CC Flash.app/Contents/MacOS/CC-Flash" 2>/dev/null || true
pkill -f "target/debug/CC-Flash" 2>/dev/null || true
pkill -f "target/release/CC-Flash" 2>/dev/null || true
for p in $(lsof -ti :5173 2>/dev/null); do kill "$p" 2>/dev/null || true; done
sleep 2
open "$APP"
ok=0
for i in $(seq 1 15); do
  if curl -s --noproxy '*' -m 3 http://127.0.0.1:1688/api/info 2>/dev/null | grep -q '"running":true'; then ok=1; break; fi
  sleep 2
done
if [ "$ok" = "1" ]; then
  echo "✔ 冒烟通过：$(basename "$APP") 启动且服务在跑"
  curl -s --noproxy '*' -m 3 http://127.0.0.1:1688/api/info
  echo
else
  echo "✘ 30s 内服务未就绪"
  exit 1
fi
