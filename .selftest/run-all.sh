#!/usr/bin/env bash
# 总控：三轮自测 → 产物瘦身三遍 → UX 八档视口深查
# 全部输出同步写入 /tmp/ccflash-selftest/ALL.log，任一环节失败继续跑完再汇总
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/ccflash-selftest; mkdir -p "$OUT"
LOG="$OUT/ALL.log"
: > "$LOG"
run() { echo; echo "######## $* ########" | tee -a "$LOG"; }

run "阶段 1/3 · 三轮全功能自测"
bash "$ROOT/.selftest/run-selftest.sh" 2>&1 | tee -a "$LOG"
S1=${PIPESTATUS[0]}

run "阶段 2/3 · 瘦身 Pass1（release 基线 + 安装窗 DMG）"
bash "$ROOT/.selftest/slim-pass1.sh" 2>&1 | tee -a "$LOG"
S2A=${PIPESTATUS[0]}

run "阶段 2/3 · 瘦身 Pass2（卷图标重制）"
bash "$ROOT/.selftest/slim-pass2.sh" 2>&1 | tee -a "$LOG"
S2B=${PIPESTATUS[0]}

run "阶段 2/3 · 瘦身 Pass3（格式对比 + 终验 + release 冒烟）"
bash "$ROOT/.selftest/slim-pass3.sh" 2>&1 | tee -a "$LOG"
S3=${PIPESTATUS[0]}

run "阶段 3/3 · UX 八档视口深查（用 release .app 的服务）"
if [ "$S3" -eq 0 ] && [ -f "$OUT/smoke-port.txt" ]; then
  CCFLASH_SELFTEST_PORT=$(cat "$OUT/smoke-port.txt") python3 "$ROOT/.selftest/cc-selftest-p4-ux.py" 2>&1 | tee -a "$LOG"
  S4=${PIPESTATUS[0]}
else
  echo "[env] release 冒烟未通过，跳过 UX，避免误测其他实例" | tee -a "$LOG"
  S4=2
fi

echo | tee -a "$LOG"
echo "############################ 总汇总: selftest=$S1 slim-pass1=$S2A slim-pass2=$S2B slim-pass3=$S3 ux=$S4 ############################" | tee -a "$LOG"
echo "全部日志: ${LOG}；截图目录: ${OUT}"
if (( S1 != 0 || S2A != 0 || S2B != 0 || S3 != 0 || S4 != 0 )); then exit 1; fi
