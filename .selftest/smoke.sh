#!/usr/bin/env bash
# 冒烟：只启动并核验本脚本创建的 .app 进程，不触碰用户已开的实例。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
APP="${1:-target/aarch64-apple-darwin/release/bundle/macos/CC-Flash.app}"
[ -d "$APP" ] || { echo "✘ 找不到 $APP"; exit 1; }
APP="$(cd "$APP" && pwd)"
EXEC_NAME=$(plutil -extract CFBundleExecutable raw -o - "$APP/Contents/Info.plist")
EXEC="$APP/Contents/MacOS/$EXEC_NAME"
[ -x "$EXEC" ] || { echo "✘ 找不到可执行文件 $EXEC"; exit 1; }
OUT=/tmp/ccflash-selftest; mkdir -p "$OUT"
# 候选端口: 偏好端口及其向上回退段 + 1688-1700 连续段; 被占端口跳过(不再中止),
# 归属证明由下方轮询的 pid==EXEC 精确比对保证。
# 2026-12-22 深检: 应用被占回退是"偏好端口+1 向上探"(实测 1704→1705), 原扫描
# 列表只带偏好端口+1688-1700 —— 偏好端口>1700 时(如现配置 1704)回退点落在
# 扫描范围外, 应用活着而脚本看不见, 冒烟假阴性。
preferred=$(cat "$HOME/.ccflash-port" 2>/dev/null || true)
ports=(1688 1689 1690 1691 1692 1693 1694 1695 1696 1697 1698 1699 1700)
if [[ "$preferred" =~ ^[0-9]+$ ]] && [ "$preferred" -ge 1 ] && [ "$preferred" -le 65535 ]; then
  ports=("$preferred" "${ports[@]}")
  for ((p = preferred + 1; p <= preferred + 12 && p <= 65535; p++)); do
    ports+=("$p")
  done
fi
free_ports=()
for port in "${ports[@]}"; do
  if lsof -nP -tiTCP:"$port" -sTCP:LISTEN 2>/dev/null | grep -q .; then
    echo "… 端口 $port 已被其他实例占用，跳过"
  else
    free_ports+=("$port")
  fi
done
[ ${#free_ports[@]} -gt 0 ] || { echo "✘ 1688-1700 端口段全部被占用，无法隔离验证"; exit 2; }
ports=("${free_ports[@]}")

# 单实例守卫按 bundle identifier 分通道: 把自测 app 的 identifier 补丁为
# com.ccflash.selftest, 与用户正在运行的正式包/旧安装共存互不影响
# (2026-12-16 修复: 原先任何 CC Flash 实例在跑都会中止自测, 用户无法边用边测)。
plutil -replace CFBundleIdentifier -string "com.ccflash.selftest" "$APP/Contents/Info.plist"
# 精准清理本路径残留实例(全路径精确比对, 不误伤用户正式包)
for candidate in $(pgrep -f "$EXEC" 2>/dev/null || true); do
  if [ "$(ps -p "$candidate" -o command= 2>/dev/null)" = "$EXEC" ]; then
    kill "$candidate" 2>/dev/null || true
  fi
done
sleep 1
# LaunchServices detaches the app from this shell. A direct background launch can
# appear healthy here yet die as soon as the test runner exits.
open -n "$APP"
APP_PID=""
ok=0
for i in $(seq 1 15); do
  for port in "${ports[@]}"; do
    candidate=$(lsof -nP -tiTCP:"$port" -sTCP:LISTEN 2>/dev/null | head -1 || true)
    if [ -n "$candidate" ] && [ "$(ps -p "$candidate" -o command= 2>/dev/null)" = "$EXEC" ] &&
       curl -s --noproxy '*' -m 3 "http://127.0.0.1:$port/api/info" 2>/dev/null | grep -q '"running":true'; then
      APP_PID=$candidate
      ok=1
      break 2
    fi
  done
  sleep 2
done
if [ "$ok" = "1" ]; then
  echo "✔ 冒烟通过：$(basename "$APP") 启动且服务在跑（端口 ${port}）"
  printf '%s\n' "$APP_PID" > "$OUT/smoke-app.pid"
  printf '%s\n' "$port" > "$OUT/smoke-port.txt"
  curl -s --noproxy '*' -m 3 "http://127.0.0.1:$port/api/info"
  echo
else
  echo "✘ 30s 内服务未就绪"
  for candidate in $(pgrep -f "$EXEC" 2>/dev/null || true); do
    if [ "$(ps -p "$candidate" -o command= 2>/dev/null)" = "$EXEC" ]; then
      kill "$candidate" 2>/dev/null || true
    fi
  done
  exit 1
fi
