#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUILD="$ROOT/.site-build/ccflashv5"
PAGES_REPO="$ROOT/.site-pages/ccflashv5.github.io"
REMOTE="https://github.com/ccflashv5/ccflashv5.github.io.git"
COMMIT_MESSAGE="${1:-chore: update ccflashv5 website}"

bash "$ROOT/scripts/build-site.sh"

# 版本一致性断言(2026-12-04, 审计 P2-13): 官网展示的版本必须等于仓库最新发布 tag,
# 滞后/回退一律拒绝部署 —— 此前官网曾长期停留在 v1.3.0 而无人发现。
LATEST_TAG="$(git -C "$ROOT" tag --sort=-v:refname | grep -E '^v[0-9]' | head -1)"
if [ -z "$LATEST_TAG" ]; then
  echo "✘ 无法从仓库 tag 推断最新发布版本，拒绝部署" >&2
  exit 1
fi
if ! grep -q "$LATEST_TAG" "$BUILD/index.html"; then
  echo "✘ 官网构建产物未包含最新发布版本 ${LATEST_TAG}，拒绝部署(请先同步 docs/site 版本信息)" >&2
  exit 1
fi
# 下载文件名断言: 防止「URL 路径同步了、资产文件名没同步」的 404 漏网(2026-12-07 审查 P1)
APP_VER="${LATEST_TAG#v}"
DL_PAGE="$BUILD/官网页面.html"
if [ -f "$DL_PAGE" ] && grep -q "releases/download/" "$DL_PAGE" && ! grep -q "CC-Flash_${APP_VER}_aarch64.dmg" "$DL_PAGE"; then
  echo "✘ 官网下载文件名未随版本同步(应为 CC-Flash_${APP_VER}_*)，拒绝部署" >&2
  exit 1
fi
# Release 公开断言(2026-12-24 深检拍板 C): 最新 tag 的 Release 不存在或仍是草稿时,
# 官网下载链接全部 404 —— 一律拒绝部署, 等 publish 完成后再跑本脚本。
REPO="$(gh repo view --json nameWithOwner -q .nameWithOwner 2>/dev/null || git -C "$ROOT" remote get-url origin | sed -E 's#.*github.com[:/]##; s#\.git$##')"
RELEASE_STATE="$(gh release view "$LATEST_TAG" --repo "$REPO" --json isDraft --jq '.isDraft' 2>/dev/null || echo missing)"
if [ "$RELEASE_STATE" != "false" ]; then
  echo "✘ Release $LATEST_TAG 未公开(不存在或草稿)，官网下载链接尚不可用，拒绝部署(publish 完成后重跑)" >&2
  exit 1
fi

if [ ! -d "$PAGES_REPO/.git" ]; then
  mkdir -p "$ROOT/.site-pages"
  git clone "$REMOTE" "$PAGES_REPO"
fi

# 多机部署保护(2026-12-04): 先 rebase 远端最新, 冲突时中止并给出手动处理指引,
# 不做任何强推 —— Pages 仓库被第二台机器更新过时, 旧逻辑会以非快进失败告终。
if ! git -C "$PAGES_REPO" pull --rebase --autostash origin main; then
  git -C "$PAGES_REPO" rebase --abort 2>/dev/null || true
  echo "✘ Pages 仓库 rebase 冲突，拒绝部署。请到 $PAGES_REPO 手动处理后重试" >&2
  exit 1
fi

rsync -a --delete --exclude ".git/" "$BUILD/" "$PAGES_REPO/"
git -C "$PAGES_REPO" add -A

if git -C "$PAGES_REPO" diff --cached --quiet; then
  printf 'No website changes to deploy.\n'
  exit 0
fi

git -C "$PAGES_REPO" commit -m "$COMMIT_MESSAGE"
git -C "$PAGES_REPO" push

printf 'Deployed: https://ccflashv5.github.io/\n'
