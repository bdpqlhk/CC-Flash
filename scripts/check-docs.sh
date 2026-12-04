#!/usr/bin/env bash
# 文档一致性校验(2026-12-04, 审计 P2-16): 文档里的版本/下线特性/历史数字
# 没有任何机制保证与代码同步 —— 此脚本在 CI 里做低成本的静态断言。
# 命中任何禁用模式即非零退出；新增禁用模式时在 FORBIDDEN 里加一行。
set -euo pipefail
export LC_ALL=en_US.UTF-8   # 多字节变量名歧义防护: 无 locale 时 $pat」 会被解析成超长变量名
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
# 注: 只放"纯过期痕迹"类模式 —— 描述"某功能已移除"的合法表述不算过期
FORBIDDEN=(
  "43 项单测"               # 过期测试数字
  "Rust 单测 56 项"         # 过期测试数字
  "<tag> <asset"            # api-push.sh 旧用法
  "未发版）"                # docs/README 版本行的历史状态残留
)
TARGETS=$(ls README.md README.en.md docs/*.md docs/site/*.html docs/guides/*.html docs/spec/*.html 2>/dev/null)
# 注: 系统自带 bash 3.2 对 heredoc 里的数组展开会合并成单行, 这里用下标循环
hit=0
i=0
while [ "$i" -lt "${#FORBIDDEN[@]}" ]; do
  pat="${FORBIDDEN[$i]}"
  i=$((i + 1))
  for f in $TARGETS; do
    [ -f "$f" ] || continue
    if grep -qF -- "$pat" "$f" 2>/dev/null; then
      echo "✘ $f 含过期表述「${pat}」(文档与代码不同步)" >&2
      hit=1
    fi
  done
done
[ "$hit" = 0 ] || exit 1

echo "✔ 文档一致性校验通过(版本=$LATEST_TAG)"
