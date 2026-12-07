#!/usr/bin/env bash
# 应急: github.com:443 不可用时, 经 api.github.com 把本地领先 main 的提交推上去, 并重建指定标签
# 用法: bash scripts/api-push.sh <标签名>   (在仓库根目录执行; 提交信息取 .git-commit-msg.txt 或最新提交)
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"   # guard-common.sh 按 $ROOT 定位(与 release.sh 同源); 此前未定义, set -u 下必崩
# REPO 从 gh 推导: 硬编码在 fork/改名场景会推错仓库
REPO=$(gh repo view --json nameWithOwner -q .nameWithOwner)
TAG="${1:?用法: $0 <标签名>}"

BASE=$(git rev-parse origin/main)
REMOTE_HEAD=$(gh api "repos/$REPO/git/ref/heads/main" --jq .object.sha)
# API 兜底只允许“本地 HEAD 在远端 main 之上”的 fast-forward。
# 否则会把远端 main 回退到旧 tree，或把 tag 指向与本地不同的提交。
git merge-base --is-ancestor "$BASE" HEAD || {
  echo "✘ 本地 HEAD 未包含 origin/main($BASE)，拒绝用 API 推送（先 fetch/rebase）" >&2
  exit 1
}
[ "$BASE" != "$(git rev-parse HEAD)" ] || {
  echo "✘ 本地 HEAD 与 origin/main 相同，没有可推送提交" >&2
  exit 1
}
if [ "$REMOTE_HEAD" != "$BASE" ]; then
  echo "✘ 远端 main 已变化($REMOTE_HEAD)，本地 origin/main=$BASE 陈旧；先 git fetch 后重试，拒绝非 fast-forward 覆盖" >&2
  exit 1
fi
BASE_TREE=$(gh api "repos/$REPO/commits/$BASE" --jq .commit.tree.sha)
MSG=$(cat .git-commit-msg.txt 2>/dev/null || git log -1 --format=%B HEAD)

# 私钥/凭据守卫: 单一出处 scripts/guard-common.sh(与 release.sh 同源, P2-14)。
# 应急通道(ref="HEAD")与 release 暂存区(ref=":0")共用同一套实现, 只差引用前缀。
source "$ROOT/scripts/guard-common.sh"
scan_secret_files "git diff --name-only \"$BASE\" HEAD" "HEAD" || exit 1

# 应急脚本只允许在 main 上操作: 否则会把 feature 分支的 HEAD 直接写成远端 main。
branch=$(git branch --show-current)
if [ "$branch" != "main" ]; then
  echo "✘ 当前分支为 '$branch', 应急推送只允许 main; 请先合并/切换分支" >&2
  exit 1
fi

# 收集变更: 逐个路径检查 HEAD 是否存在 —— 删除/改名时远端旧路径也要显式置 null,
# 不能像旧版那样 --diff-filter=d 跳过, 否则远端会残留已删除文件。
LINES=()
add_path() {
  local f="$1"
  [ -z "$f" ] && return
  if git cat-file -e "HEAD:$f" 2>/dev/null; then
    echo "上传 blob: $f"
    # 内容取 HEAD 而非工作区: 旧版 base64 -i "$f" 会把未提交改动推上远端
    local B64 SHA MODE
    B64=$(git show "HEAD:$f" | base64 | tr -d '\n')
    # 不能把 base64 当 argv 传: >780KB 文件会超过 ARG_MAX(E2BIG), 应急通道失效
    local TMPJ; TMPJ=$(mktemp)
    printf '{"content":"%s","encoding":"base64"}' "$B64" > "$TMPJ"
    SHA=$(gh api "repos/$REPO/git/blobs" --input "$TMPJ" --jq .sha)
    rm -f "$TMPJ"
    MODE=$(git ls-tree HEAD -- "$f" | awk '{print $1}')
    LINES+=("${f}"$'\t'"${MODE:-100644}"$'\t'"$SHA")
  else
    echo "删除远端 blob: $f"
    LINES+=("${f}"$'\t100644\t')
  fi
}
# --name-status 才能看到重命名/复制的旧路径: --name-only 对 R 只输出新路径,
# 旧文件会永远留在远端树里(可能含废弃配置/密钥), 与本地 HEAD 不一致
while IFS=$'\t' read -r st a b; do
  case "$st" in
    R*|C*) add_path "$a"; add_path "$b" ;;
    D*)    add_path "$a" ;;
    *)     add_path "$a" ;;
  esac
done < <(git diff --name-status "$BASE" HEAD)
if [ ${#LINES[@]} -eq 0 ]; then echo "本地与远程无差异, 无需推送"; exit 0; fi

TREE_JSON=$(printf '%s\n' "${LINES[@]}" | BASE_TREE="$BASE_TREE" node -e '
const fs = require("fs");
const lines = fs.readFileSync(0, "utf8").split("\n").filter(Boolean);
const tree = lines.map(l => {
  const [path, mode, sha] = l.split("\t");
  return { path, mode: mode || "100644", type: "blob", sha: sha || null };
});
process.stdout.write(JSON.stringify({ base_tree: process.env.BASE_TREE, tree }));
')
NEW_TREE=$(gh api "repos/$REPO/git/trees" --input - --jq .sha <<< "$TREE_JSON")
# 树一致性校验: 重命名/删除漏项会让远端树与本地 HEAD 不同, 必须中止而不是继续打 tag
LOCAL_TREE=$(git rev-parse 'HEAD^{tree}')
if [ "$NEW_TREE" != "$LOCAL_TREE" ]; then
  echo "✘ 远端树($NEW_TREE)与本地 HEAD 树($LOCAL_TREE)不一致, 已中止; 请检查重命名/删除处理"
  exit 1
fi
NEW_COMMIT=$(gh api "repos/$REPO/git/commits" -f message="$MSG" -f tree="$NEW_TREE" -f "parents[]=$BASE" --jq .sha)
# 先移 tag 后推 main(与 release.sh 同序): main 触发的 CI 要在 tags 终态之后 checkout,
# 否则 check-docs 拉到「旧 tag 已删/新 tag 未推」窗口会判旧版本致门禁假红(2026-12-07 实测)

# 已存在 tag / 已公开 Release 时默认拒绝重写, 避免资产与 tag 代码不一致。
# 只有明确设置 CCFLASH_ALLOW_TAG_MOVE=1 才允许移动旧 tag（仍会先确认 Release 是草稿）。
TAG_EXISTS=0
if gh api "repos/$REPO/git/ref/tags/$TAG" >/dev/null 2>&1; then
  TAG_EXISTS=1
  if [ "${CCFLASH_ALLOW_TAG_MOVE:-${FORCE_REPUBLISH:-0}}" != "1" ]; then
    echo "✘ tag $TAG 已存在；拒绝覆盖。请使用新版本 tag，或显式设置 CCFLASH_ALLOW_TAG_MOVE=1" >&2
    exit 1
  fi
  if RELEASE_DRAFT=$(gh api "repos/$REPO/releases/tags/$TAG" --jq .draft 2>/tmp/cc-api-push-release.err); then
    :
  elif grep -qiE 'not found|404' /tmp/cc-api-push-release.err; then
    RELEASE_DRAFT=missing
  else
    echo "✘ 无法确认 Release 状态（网络/API/权限错误），拒绝移动 tag" >&2
    cat /tmp/cc-api-push-release.err >&2
    exit 1
  fi
  if [ "$RELEASE_DRAFT" = "false" ]; then
    echo "✘ Release $TAG 已公开，拒绝移动 tag/替换线上资产" >&2
    exit 1
  fi
fi
# 先创建 tag object 再移动 ref: 旧实现先删 ref, 后续失败会留下“tag 消失”的状态
TS=$(gh api "repos/$REPO/git/tags" -f tag="$TAG" -f message="$TAG" -f object="$NEW_COMMIT" -f type=commit --jq .sha)
if [ "$TAG_EXISTS" = 1 ]; then
  gh api -X PATCH "repos/$REPO/git/refs/tags/$TAG" -f sha="$TS" -F force=true --jq .ref >/dev/null
else
  gh api -X POST "repos/$REPO/git/refs" -f ref="refs/tags/$TAG" -f sha="$TS" --jq .ref >/dev/null
fi
echo "✔ 标签 $TAG 已指向 $NEW_COMMIT, 构建将自动触发"
# 最后更新 main(失败时 tag/构建已就绪, 仅 main 落后; 443 恢复后 git push origin main 补齐)
if ! gh api -X PATCH "repos/$REPO/git/refs/heads/main" -f sha="$NEW_COMMIT" --jq .object.sha >/dev/null; then
  echo "✘ main 更新失败(tag/构建已就绪)。网络恢复后: git push origin main" >&2
  exit 1
fi
echo "✔ main 已通过 API 更新: $NEW_COMMIT"
rm -f .git-commit-msg.txt
echo "完成。本地同步前先确认没有未提交改动(有则 git stash): git fetch origin && git reset --hard origin/main && git fetch --tags --force"
