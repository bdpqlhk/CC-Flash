#!/usr/bin/env bash
# 三轮自测会调用停服接口，只能在本脚本启动的实例上运行。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/ccflash-selftest; mkdir -p "$OUT"
APP_PID=""
DEV_PID=""
VITE_PID=""
PORT=$(cat "$HOME/.ccflash-port" 2>/dev/null || true)
[[ "$PORT" =~ ^[0-9]+$ ]] && [ "$PORT" -ge 1 ] && [ "$PORT" -le 65535 ] || PORT=1688
listener_pid() { lsof -nP -tiTCP:"$1" -sTCP:LISTEN 2>/dev/null | head -1; }
is_child_of() {
  local pid="$1" ancestor="$2" parent
  for _ in $(seq 1 12); do
    [ "$pid" = "$ancestor" ] && return 0
    parent=$(ps -p "$pid" -o ppid= 2>/dev/null | tr -d ' ')
    [ -z "$parent" ] || [ "$parent" = 1 ] && return 1
    pid="$parent"
  done
  return 1
}
is_debug_app() { ps -p "$1" -o command= 2>/dev/null | grep -Eq '(^|/)target/debug/CC-Flash($| )'; }
owns_port() {
  local pid="$1" port="$2"
  [ -n "$pid" ] && [ -n "$DEV_PID" ] && is_debug_app "$pid" && is_child_of "$pid" "$DEV_PID" &&
    [ "$(lsof -nP -tiTCP:"$port" -sTCP:LISTEN 2>/dev/null | sort -u)" = "$pid" ]
}
ready_port() {
  local pid="$1" port="$2"
  owns_port "$pid" "$port" &&
    curl -fsS --noproxy '*' -m 2 "http://127.0.0.1:$port/api/info" 2>/dev/null | grep -q '"running":true' &&
    owns_port "$pid" "$port"
}
find_ready_port() {
  local pid="$1" actual
  for actual in $(lsof -nP -a -p "$pid" -iTCP -sTCP:LISTEN -Fn 2>/dev/null |
                  sed -nE 's/^n.*:([0-9]+)$/\1/p' | sort -u); do
    if ready_port "$pid" "$actual"; then
      printf '%s\n' "$actual"
      return 0
    fi
  done
  return 1
}
stop_owned() {
  if [ -n "$APP_PID" ] && is_debug_app "$APP_PID" && is_child_of "$APP_PID" "$DEV_PID"; then
    kill "$APP_PID" 2>/dev/null || true
  fi
  if [ -n "$VITE_PID" ] && is_child_of "$VITE_PID" "$DEV_PID" &&
     ps -p "$VITE_PID" -o command= 2>/dev/null | grep -F 'vite' >/dev/null; then
    kill "$VITE_PID" 2>/dev/null || true
  fi
  if [ -n "$DEV_PID" ] && is_child_of "$DEV_PID" "$$" &&
     ps -p "$DEV_PID" -o command= 2>/dev/null | grep -F 'npm run tauri dev' >/dev/null; then
    kill "$DEV_PID" 2>/dev/null || true
  fi
  APP_PID=""
  VITE_PID=""
  DEV_PID=""
}
trap stop_owned EXIT

if [ -n "$(listener_pid "$PORT")" ] || [ -n "$(listener_pid 1688)" ] || [ -n "$(listener_pid 5173)" ] ||
   pgrep -f '[C]C-Flash|[C]C Flash' >/dev/null 2>&1; then
  echo "[env] 已有服务、开发端口或应用实例；自测会停服，请使用隔离测试环境"
  exit 2
fi

ensure_server() {
  if ready_port "$APP_PID" "$PORT"; then
    return 0
  fi
  stop_owned
  sleep 2
  if [ -n "$(listener_pid "$PORT")" ] || [ -n "$(listener_pid 5173)" ]; then
    echo "[env] $PORT 或 5173 被其他进程占用，停止自测"
    return 1
  fi
  echo "[env] 启动本轮 npm run tauri dev ..."
  npm run tauri dev > "$OUT/dev.log" 2>&1 &
  DEV_PID=$!
  local candidate actual vite_candidate
  for i in $(seq 1 60); do
    if ! kill -0 "$DEV_PID" 2>/dev/null; then break; fi
    vite_candidate=$(listener_pid 5173)
    if [ -n "$vite_candidate" ] && is_child_of "$vite_candidate" "$DEV_PID"; then VITE_PID=$vite_candidate; fi
    # Read the child socket, not the preferred-port file (which can still be stale).
    for candidate in $(pgrep -f 'target/debug/[C]C-Flash($| )'); do
      if ! is_debug_app "$candidate" || ! is_child_of "$candidate" "$DEV_PID"; then continue; fi
      APP_PID=$candidate
      if actual=$(find_ready_port "$candidate"); then
        PORT=$actual
        export CCFLASH_SELFTEST_PORT="$PORT"
        echo "[env] 本轮服务就绪，PID=${APP_PID}，端口=${PORT}"
        return 0
      fi
    done
    sleep 3
  done
  echo "[env] 服务 $PORT 在 180s 内未就绪，dev.log 尾部："
  tail -15 "$OUT/dev.log" 2>/dev/null || true
  return 1
}

TOTAL_FAIL=0
for ROUND in 1 2 3; do
  echo
  echo "############################ 第 $ROUND / 3 轮 ############################"
  ensure_server || exit 2
  owns_port "$APP_PID" "$PORT" || exit 2
  echo "---- p1 桌面浏览器 ----";  python3 "$ROOT/.selftest/cc-selftest-p1.py"; R1=$?
  owns_port "$APP_PID" "$PORT" || exit 2
  echo "---- p2 手机/iPad ----";    python3 "$ROOT/.selftest/cc-selftest-p2.py"; R2=$?
  owns_port "$APP_PID" "$PORT" || exit 2
  echo "---- p3 API 边界 ----";    python3 "$ROOT/.selftest/cc-selftest-p3.py"; R3=$?
  echo ">>> 第 $ROUND 轮结果: p1=$R1 p2=$R2 p3=$R3"
  [ "$R1" != 0 ] && TOTAL_FAIL=$((TOTAL_FAIL+1))
  [ "$R2" != 0 ] && TOTAL_FAIL=$((TOTAL_FAIL+1))
  [ "$R3" != 0 ] && TOTAL_FAIL=$((TOTAL_FAIL+1))
done

echo
echo "############################ 汇总: 3 轮中 $TOTAL_FAIL 个脚本次失败 ############################"
exit $TOTAL_FAIL
