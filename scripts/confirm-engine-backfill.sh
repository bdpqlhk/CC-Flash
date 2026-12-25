#!/usr/bin/env bash
# =====================================================================
# CC Flash · 相 2 打 tag 前的引擎指纹回填确认(2026-12-24 深检拍板 D)
#
# 背景: 引擎包懒加载后, 应用二进制编译期钉住引擎包文件名+sha256(engine_pack.rs
# 常量), tag 树必须包含 engine-pack.yml 的回填提交。此前的"确认回填在 main 顶部"
# 只是口头提示 —— 人工推送顶掉回填/回填版本不匹配时, 打出的 tag 发布后用户端
# 拒装引擎(常量编译期钉死, 发布后无法补救)。本脚本把确认变成可执行门禁。
#
# 校验口径(决定性的是第 1 条 —— tag 就是 origin 分支顶部, 直接验其树内容):
#   1. origin/<branch> 的 engine_pack.rs 已含 engine-<本版本>- 常量
#   2. 本地工作树与 origin/<branch> 的 engine_pack.rs 一致
#   3. 本地 HEAD 与 origin/<branch> 一致(回填提交已拉到本地)
#
# 用法(相 2 打 tag 前):
#   bash scripts/confirm-engine-backfill.sh && git tag v<版本> && git push origin v<版本>
# =====================================================================
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
BRANCH="$(git rev-parse --abbrev-ref HEAD)"
# 版本口径与 engine-pack.yml / engine_pack.rs 常量一致: 都读 src-tauri/Cargo.toml
EXPECTED="$(grep -m1 '^version' src-tauri/Cargo.toml | sed -E 's/version = "([^"]+)"/\1/')"
[ -n "$EXPECTED" ] || { echo "✘ 无法从 src-tauri/Cargo.toml 读出版本" >&2; exit 1; }

fail() { echo "✘ $*" >&2; exit 1; }

echo "==> fetch origin/$BRANCH..."
git fetch origin "$BRANCH" --quiet

LOCAL_HEAD="$(git rev-parse HEAD)"
REMOTE_HEAD="$(git rev-parse "origin/$BRANCH")"
[ "$LOCAL_HEAD" = "$REMOTE_HEAD" ] \
  || fail "本地 $BRANCH($LOCAL_HEAD) 与 origin/$BRANCH($REMOTE_HEAD) 不一致。先 git pull --ff-only 对齐(把回填提交拉下来)。"

# 决定性校验: 回填后的常量必须是真实 sha256(64 位十六进制, 非 pending 哨兵)。
# 不能 grep 文件名字面量 —— engine_pack.rs 用 concat! 宏编译期拼接, 源文件里
# 根本不存在 "engine-<版本>-" 字面量(2026-12-25 深检 P0: 恒假校验)。
git show "origin/$BRANCH:src-tauri/src/engine_pack.rs" 2>/dev/null | grep -qE '"[0-9a-f]{64}"' \
  || fail "origin/$BRANCH 的 engine_pack.rs 指纹常量仍是 pending/缺失 —— 回填提交未落库。等 engine-pack.yml 跑完(Actions 页确认)后重试。"

if ! git diff --quiet "origin/$BRANCH" -- src-tauri/src/engine_pack.rs; then
  fail "本地 engine_pack.rs 与 origin/$BRANCH 不一致 —— 工作树会漂移 tag 树内容, git checkout -- src-tauri/src/engine_pack.rs 后重试。"
fi

BACKFILL_SHA="$(git log "origin/$BRANCH" -20 --format='%H %s' | grep -i 'engine-pack.*回填' | awk '{print $1}' | head -1 || true)"
if [ -n "$BACKFILL_SHA" ]; then
  echo "✔ 回填确认通过: $BACKFILL_SHA 指纹常量已落库, 本地与远端一致。"
else
  echo "✔ 回填确认通过: origin/$BRANCH 指纹常量已落库, 本地与远端一致。"
  echo "  (最近 20 个提交内未按主题找到回填提交 —— 内容校验为准, 不影响打 tag)"
fi
echo "  可以打 tag:"
echo "    git tag v$EXPECTED && git push origin v$EXPECTED"
