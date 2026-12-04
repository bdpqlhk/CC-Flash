#!/usr/bin/env bash
# 文档一致性校验(2026-12-04, 审计 P2-16): 文档里的版本/下线特性/历史数字
# 没有任何机制保证与代码同步 —— 此脚本在 CI 里做低成本的静态断言。
# 命中任何禁用模式即非零退出；新增禁用模式时在 FORBIDDEN 里加一行。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# 1) 版本一致: docs/README.md 与官网源页面必须含仓库最新 v* tag
LATEST_TAG="$(git tag --sort=-v:refname | grep -E '^v[0-9]' | head -1)"
if [ -z "$LATEST_TAG" ]; then
  echo "✘ 仓库无 v* tag, 无法校验文档版本" >&2
  exit 1
fi
for f in docs/README.md docs/site/官网页面.html; do
  if ! grep -q "$LATEST_TAG" "$f"; then
    echo "✘ $f 未包含最新发布版本 $LATEST_TAG(文档滞后于代码)" >&2
    exit 1
  fi
done

# 2) 禁用模式: 已移除的功能/已删除的文案不得再出现在"当前代码"文档里
#    (docs/history、docs/design、docs/planning 是历史存档, 不参与校验)
FORBIDDEN=(
  "跨网段扫描」入口"        # 已移除的设置入口
  "手动「跨网段扫描"        # 同上旧文案
  "TIP_QR"                  # 已删除的常量
  "43 项单测"               # 过期测试数字
  "Rust 单测 56 项"         # 过期测试数字
  "<tag> <asset"            # api-push.sh 旧用法
)
TARGETS=$(ls README.md README.en.md docs/*.md docs/site/*.html docs/guides/*.html docs/spec/*.html 2>/dev/null)
hit=0
while IFS= read -r pat; do
  [ -z "$pat" ] && continue
  while IFS= read -r f; do
    [ -z "$f" ] && continue
    if grep -qF "$pat" "$f" 2>/dev/null; then
      echo "✘ $f 含过期表述「$pat」(文档与代码不同步)" >&2
      hit=1
    fi
  done <<EOF2
$TARGETS
EOF2
done <<EOF1
${FORBIDDEN[@]}
EOF1
[ "$hit" = 0 ] || exit 1

echo "✔ 文档一致性校验通过(版本=$LATEST_TAG)"
