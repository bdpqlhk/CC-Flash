#!/usr/bin/env bash
# 一键自测（三轮循环）：确保真实环境运行 → 每轮跑 p1/p2/p3 → 停服后自动恢复环境
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/ccflash-selftest; mkdir -p "$OUT"

ensure_server() {
  if curl -s --noproxy '*' -m 2 http://127.0.0.1:1688/api/info 2>/dev/null | grep -q '"running":true'; then
    return 0
  fi
  echo "[env] 清理所有 CC-Flash 实例(debug/release 应用 + vite)..."
  # 必须连 release .app 一起杀: 它进程存活时(即使服务已停)会让新实例被
  # single-instance 守卫直接退出, 服务永远起不来
  pkill -f "CC-Flash.app/Contents/MacOS/CC-Flash" 2>/dev/null
  pkill -f "CC Flash.app/Contents/MacOS/CC Flash" 2>/dev/null
  pkill -f "CC Flash.app/Contents/MacOS/CC-Flash" 2>/dev/null
  pkill -f "target/debug/CC-Flash" 2>/dev/null
  pkill -f "target/release/CC-Flash" 2>/dev/null
  for p in $(lsof -ti :5173 2>/dev/null); do kill "$p" 2>/dev/null; done
  sleep 2
  echo "[env] 后台启动 npm run tauri dev ..."
  nohup npm run tauri dev > "$OUT/dev.log" 2>&1 &
  echo $! > "$OUT/dev.pid"
  local ok=0
  for i in $(seq 1 60); do
    if curl -s --noproxy '*' -m 2 http://127.0.0.1:1688/api/info 2>/dev/null | grep -q '"running":true'; then ok=1; break; fi
    sleep 3
  done
  if [ "$ok" != "1" ]; then
    echo "[env] 服务 180s 未就绪，dev.log 尾部："; tail -15 "$OUT/dev.log" 2>/dev/null
    return 1
  fi
  echo "[env] 服务就绪"
}

TOTAL_FAIL=0
for ROUND in 1 2 3; do
  echo
  echo "############################ 第 $ROUND / 3 轮 ############################"
  ensure_server || exit 2
  echo "---- p1 桌面浏览器 ----";  python3 "$ROOT/.selftest/cc-selftest-p1.py"; R1=$?
  echo "---- p2 手机/iPad ----";    python3 "$ROOT/.selftest/cc-selftest-p2.py"; R2=$?
  echo "---- p3 API 边界 ----";    python3 "$ROOT/.selftest/cc-selftest-p3.py"; R3=$?
  echo ">>> 第 $ROUND 轮结果: p1=$R1 p2=$R2 p3=$R3"
  [ "$R1" != 0 ] && TOTAL_FAIL=$((TOTAL_FAIL+1))
  [ "$R2" != 0 ] && TOTAL_FAIL=$((TOTAL_FAIL+1))
  [ "$R3" != 0 ] && TOTAL_FAIL=$((TOTAL_FAIL+1))
done

# 收尾：p3 停了服务，为后续截图/瘦身恢复环境
echo; echo "[env] 恢复环境（重启 dev 应用）..."
ensure_server || echo "[env] ⚠ 环境未恢复，后续步骤需手动处理"

echo
echo "############################ 汇总: 3 轮中 $TOTAL_FAIL 个脚本次失败 ############################"
exit $TOTAL_FAIL
