#!/usr/bin/env bash
# =====================================================================
# CC Flash · 一键发版脚本
#
# 用法:
#   ./scripts/release.sh <版本号> [提交信息]
#   例: ./scripts/release.sh 1.2.0
#       ./scripts/release.sh 1.2.0 "feat: 新增xxx"
#       ./scripts/release.sh 1.2.1.1 "fix: xxx"   # 四段: 完整四段作 tag, 应用版本取前三段
#
# 流程:
#   升版本(Cargo.toml 唯一来源, 自动刷新 Cargo.lock)
#   → 提交已暂存的内容和六个版本文件 → 打 v* 标签 → 推送
#   其他文件仅取暂存版本；未暂存和未跟踪的内容不随发版提交。
#   → 触发 GitHub Actions 自动构建 macOS/Windows/Android 并挂 Release
#
# 网络兜底: git 推送标签失败时自动改走 GitHub API 建 tag 引用(等效触发);
#           推送均带 3 次重试。iOS 真机包需开发者账号(workflow 内有模板)。
# =====================================================================
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# 私钥/凭据守卫变量单一出处在 guard-common.sh(与 api-push 同源, P2-14);
# 未 source 时 SECRET_CONTENT_RE 在 set -u 下直接 unbound, 发版中途中断。
source "$ROOT/scripts/guard-common.sh"

VERSION="${1:-}"
MSG="${2:-}"

# 四段版本 X.Y.Z.W 的第四段是同一应用版本内的迭代构建号:
# git tag 用完整四段(v1.2.1.1), 应用版本取前三段(1.2.1) ——
# Cargo 只接受 semver, Cargo.toml 里写 1.2.1.1 会直接构建失败, 故必须拆分。
TAG_VERSION="$VERSION"
APP_VERSION="$VERSION"
if [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  APP_VERSION="${VERSION%.*}"
fi

# ---------- 前置检查 ----------
[ -z "$VERSION" ] && { echo "用法: $0 <版本号 X.Y.Z 或 X.Y.Z.W> [提交信息]"; exit 1; }
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(\.[0-9]+)?$ ]] || { echo "✘ 版本号需为 X.Y.Z 或 X.Y.Z.W 格式: $VERSION"; exit 1; }
command -v gh >/dev/null 2>&1 || { echo "✘ 缺少 gh CLI (https://cli.github.com)"; exit 1; }
# D 角标出门守卫(2026-12-22 实锤: debug 打包流程执行了图标覆盖但还原未跑, D 图标
# 经 git add -A 入库随 v1.3.3.1 发布出门) —— icons/ 内任一文件与 debug-icons D 版
# 哈希一致即判定"处于 debug 覆盖态", 拒绝发版。
if [ -d src-tauri/debug-icons ]; then
  for f in src-tauri/debug-icons/*; do
    name=$(basename "$f")
    [ -f "src-tauri/icons/$name" ] || continue
    if cmp -s "$f" "src-tauri/icons/$name"; then
      echo "✘ src-tauri/icons/$name 与 debug-icons D 角标版相同 —— 图标处于 debug 覆盖态，拒绝发版" >&2
      echo "  还原: git checkout <最近发布tag> -- src-tauri/icons/ 或手跑 debug 流程第③步" >&2
      exit 1
    fi
  done
fi
# 远端已有同名 tag 时默认拒绝: 重发会覆盖已公开 Release 的资产指向,
# 造成"Release 资产 ≠ tag 代码"。确认安全后用 FORCE_REPUBLISH=1 显式放行。
remote_tag=$(git ls-remote --tags origin "refs/tags/v$TAG_VERSION" 2>/dev/null || true)
if [ -n "$remote_tag" ]; then
  if [ "${FORCE_REPUBLISH:-0}" != "1" ]; then
    echo "✘ 远端已存在 tag v$TAG_VERSION"
    echo "  重发会覆盖已发布产物；确认该 tag 尚无公开 Release 后可设置 FORCE_REPUBLISH=1 重跑。"
    exit 1
  fi
  # 重发必须重建 tag 才能重新触发 Actions: 已公开的 Release 绝不允许移动 tag。
  # fail-closed: 网络/权限/API 错误不能等同于"未公开"；只有明确读到 draft=true
  # 或确认 Release 不存在时才允许移动 tag。
  if draft_state=$(gh release view "v$TAG_VERSION" --json isDraft -q .isDraft 2>&1); then
    if [ "$draft_state" != "true" ]; then
      echo "✘ Release v$TAG_VERSION 不是已确认的草稿，拒绝删除/移动 tag"
      exit 1
    fi
  else
    if ! grep -qiE 'not found|404' <<< "$draft_state"; then
      echo "✘ 无法确认 Release v$TAG_VERSION 状态（网络/API/权限错误），拒绝移动 tag"
      printf '%s\n' "$draft_state"
      exit 1
    fi
  fi
  FORCE_TAG=1
  echo "⚠ FORCE_REPUBLISH=1: 允许重发 v${TAG_VERSION}（稍后删除远端旧 tag）"
fi

BRANCH="$(git branch --show-current)"
# detached HEAD 下 BRANCH 为空, 尾部 git push origin "" 必失败且报错无指向 —— 提前拦
[ -n "$BRANCH" ] || { echo "✘ 当前处于 detached HEAD, 无法确定推送分支; 请先 git checkout main"; exit 1; }
[ "$BRANCH" = "main" ] || echo "⚠ 当前分支是 $BRANCH (推荐在 main 上发版)"

REPO=$(gh repo view --json nameWithOwner -q .nameWithOwner 2>/dev/null || true)
[ -z "$REPO" ] && REPO=$(git remote get-url origin | sed -E 's#.*github.com[:/]##; s#\.git$##')
echo "仓库: $REPO"

version_files=(src-tauri/Cargo.toml src-tauri/Cargo.lock src/config.js
               package.json package-lock.json src-tauri/tauri.conf.json)
# 脚本会机械改写的文档全集(版本串/下载链接/日期): 备份、回滚、提交面共用
DOC_FILES="$(ls README.md README.en.md docs/*.md docs/site/*.html docs/guides/*.html docs/spec/*.html src/Intro.vue 2>/dev/null || true)"
index=$(git rev-parse --git-path index)
index="$(cd "$(dirname "$index")" && pwd)/$(basename "$index")"
candidate="$index.lock"
# 和 Git 使用同一把锁。提交成功前，用户的 index 始终不动。
(set -C; : > "$candidate") || { echo "✘ 无法锁定 index，请检查其他 Git 操作"; exit 1; }
VERSION_CHANGED=0
COMMITTED=0
RESTORE_DIR=""
RESTORE_PATHS=()
# 失败回滚: 按运行前的 worktree 快照逐个恢复脚本改写过的文件。旧实现用
# `git checkout-index -f` 从 index 还原, 会把未暂存/未提交的文档改动一起抹掉
# (2026-12-27 实锤: 一次门禁失败清空当天下午整批未提交文档同步)。快照回滚不碰
# index 里的用户暂存内容, 也保留尚未提交的文档改动。
restore_on_fail() {
  local rc=$? f
  if [ "$COMMITTED" = 0 ]; then
    if [ "$VERSION_CHANGED" = 1 ] && [ -n "$RESTORE_DIR" ] && [ "${#RESTORE_PATHS[@]}" -gt 0 ]; then
      for f in "${RESTORE_PATHS[@]}"; do
        cp -p -- "$RESTORE_DIR/$f" "$f" || rc=1
      done
    fi
    rm -f -- "$candidate"
  fi
  if [ -n "$RESTORE_DIR" ]; then rm -rf -- "$RESTORE_DIR"; fi
  return "$rc"
}
trap restore_on_fail EXIT
cp -p -- "$index" "$candidate"
export GIT_INDEX_FILE="$candidate"
for f in "${version_files[@]}"; do
  if [[ -L "${f%/*}" || ! -f "$f" || -L "$f" || "$(git ls-files -v -- "$f")" != "H $f" ]] ||
     ! git diff-files --quiet -- "$f"; then
    echo "✘ $f 必须是已跟踪且没有未暂存修改的普通文件；请先处理该文件"
    exit 1
  fi
done
# 三个文档文件由 1.5 节整文件改写并随发版提交: 发版前必须先处理干净(终审 P1)
for f in docs/README.md docs/site/官网页面.html README.md; do
  if ! git diff-files --quiet -- "$f"; then
    echo "✘ $f 有未暂存修改, 请先提交或 git stash 后再发版" >&2
    exit 1
  fi
done

# ---------- 1) 升版本 ----------
CUR=$(grep -m1 '^version' src-tauri/Cargo.toml | sed 's/[^0-9.]//g' || true)
[ -n "$CUR" ] || { echo "✘ 无法从 Cargo.toml 读取版本号"; exit 1; }
if [ "$TAG_VERSION" = "$CUR" ] && [ "${FORCE_REPUBLISH:-0}" != "1" ]; then
  echo "✘ 版本号未变化(仍是 $CUR), 请传新版本号；重发同一版本请设置 FORCE_REPUBLISH=1"
  exit 1
fi
echo "应用版本: $CUR → ${APP_VERSION}, tag: v$TAG_VERSION"
# 改任何文件前先快照 worktree 原内容; 失败时 trap 按快照恢复(保留未提交改动)。
# 备份失败时尚未动过任何文件, 直接中止。
RESTORE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/ccflash-release-restore.XXXXXX")" || { echo "✘ 无法创建回滚快照目录"; exit 1; }
for f in "${version_files[@]}"; do
  mkdir -p -- "$(dirname -- "$RESTORE_DIR/$f")" && cp -p -- "$f" "$RESTORE_DIR/$f" || { echo "✘ 无法备份 $f 到回滚快照"; exit 1; }
  RESTORE_PATHS+=("$f")
done
for f in $DOC_FILES; do
  mkdir -p -- "$(dirname -- "$RESTORE_DIR/$f")" && cp -p -- "$f" "$RESTORE_DIR/$f" || { echo "✘ 无法备份 $f 到回滚快照"; exit 1; }
  RESTORE_PATHS+=("$f")
done
# 一旦开始改版本文件, 后续任何失败(缺 cargo/hook 拒绝/网络中断)都由 trap 按快照回滚
VERSION_CHANGED=1
# 只改 [package] 段: 未来出现 [workspace.package].version 或多行依赖版本时,
# 行首全局替换会把依赖版本一起改成应用版本。
perl -pi -e 'if (/^\[package\]/ .. /^\[(?!package\])/){s/^version = ".*"/version = "'"$APP_VERSION"'"/}' src-tauri/Cargo.toml
# 同步前端兜底版本与 package.json —— APP_VERSION_FALLBACK 与 Cargo.toml 脱同步会
# 让更新检查在 invoke 未返回时拿 1.0.0 参与比较, 误弹"发现新版本"
perl -pi -e "s/APP_VERSION_FALLBACK = \".*\"/APP_VERSION_FALLBACK = \"$APP_VERSION\"/" src/config.js
# 只同步根版本，不改用户暂存的其他字段。
node -e "const fs=require('fs'),f='package.json',j=JSON.parse(fs.readFileSync(f));j.version=process.argv[1];fs.writeFileSync(f,JSON.stringify(j,null,2)+'\n')" "$APP_VERSION"
# Android versionCode: 四段迭代(z 段)必须递增, 否则系统/市场把新包当同版本拒绝覆盖。
# 映射 major*1e7 + minor*1e5 + patch*1e2 + build, 上限 2.1e9。
IFS=. read -r vM vN vP vB <<< "$VERSION"
vB=${vB:-0}
# 先按十进制归一(10#): 直接对 "08" 做算术比较会报 value too great for base, 错误信息会误导
for part in "$vM" "$vN" "$vP" "$vB"; do
  # 前导零直接拒绝: "1.08.0" 会写进 Cargo.toml 后被 cargo metadata 以
  # "invalid leading zero" 拒绝, 用户看到的是晦涩的 cargo 报错(B3-7)
  if [[ "$part" =~ ^0[0-9]+$ ]]; then
    echo "✘ 版本段不得含前导零(cargo 会拒绝): $VERSION"
    exit 1
  fi
  part=$((10#$part))
  [[ "$part" -ge 0 && "$part" -lt 100 ]] || { echo "✘ 版本段需在 0-99: $VERSION"; exit 1; }
done
NEW_VCODE=$((10#$vM * 10000000 + 10#$vN * 100000 + 10#$vP * 100 + 10#$vB))
# macOS CFBundleVersion 只允许 1-3 段整数: 四段 tag 映射为 M.N.(P*100+B),
# 如 1.2.9.2 → 1.2.902(第三段上限 99*100+99=9999, 满足 Apple 规范, 上架/公证不被拒)
BUNDLE_VER="$vM.$vN.$((10#$vP * 100 + 10#$vB))"
node -e "const fs=require('fs');const f='src-tauri/tauri.conf.json';const j=JSON.parse(fs.readFileSync(f,'utf8'));j.bundle=j.bundle||{};j.bundle.android=Object.assign({},j.bundle.android,{versionCode:Number(process.argv[1])});j.bundle.macOS=Object.assign({},j.bundle.macOS,{bundleVersion:process.argv[2]});fs.writeFileSync(f,JSON.stringify(j,null,2)+'\n')" "$NEW_VCODE" "$BUNDLE_VER"
# 同步 package-lock 根 version(两处): 勿用全局 sed(lock 里有几千行依赖 version 字段)
node -e "const fs=require('fs'),f='package-lock.json',j=JSON.parse(fs.readFileSync(f));j.version=j.packages[''].version=process.argv[1];fs.writeFileSync(f,JSON.stringify(j,null,2)+'\n')" "$APP_VERSION"
cargo metadata --manifest-path src-tauri/Cargo.toml --format-version 1 >/dev/null  # 刷新 Cargo.lock
echo "Cargo.toml → $(grep -m1 '^version' src-tauri/Cargo.toml)"
echo "config.js  → $(grep -m1 'APP_VERSION_FALLBACK' src/config.js)"

# ---------- 1.5) 文档全量版本同步 + 滞后阻断 ----------
# 打 tag 时自动执行用户要求的文档同步: README/docs 全部文件/介绍页的版本串、官网
# 版本与下载链接、发布日期。内容级更新(新功能描述/行为口径)无法脚本化, 由末尾的
# 残留检查阻断: 文档里仍有上一版本串时拒绝发版, 强制先人工同步。
PREV_TAG="$(git tag --sort=-v:refname | grep -E '^v[0-9]' | head -1)"
# Cargo 版本 = tag 前三段(四段 tag 的第四段是构建号, 不进引擎包文件名)
EXPECTED_CARGO_VER="$(echo "$TAG_VERSION" | awk -F. '{if (NF>=4) print $1"."$2"."$3; else print $0}')"
# 暂存面说明: 文档替换在 worktree 进行, §2 的 git add -- $DOC_FILES 会把替换后
# 内容一并入库 —— 预期流程是发版前完成文档同步(或接受脚本内机械版本替换)。
if [ -n "$PREV_TAG" ] && [ "$PREV_TAG" != "v$TAG_VERSION" ]; then
  OLD_TAG="$PREV_TAG"
  OLD_APP="${PREV_TAG#v}"
  # 残留门禁按字面量版本号匹配: 转义点号, 否则 "1.3.3.3" 会命中 CSS 里的
  # 1.33333rem 造成假红(2026-12-27 实测); perl 替换侧用 \Q...\E 本就是字面量
  OLD_TAG_RE="${OLD_TAG//./\\.}"
  OLD_APP_RE="${OLD_APP//./\\.}"
  for f in $DOC_FILES; do
    # (?![0-9.]) 负向断言: 1.3.3 → 1.3.3.1 这类"超集版本"重跑时不得把已替换的
    # v1.3.3.1 再咬成 v1.3.3.1.1; 同时保护 1.3.300 这类 bundleVersion 串(审查发版实测)
    perl -pi -e "s/\Q${OLD_TAG}\E(?![0-9.])/v${TAG_VERSION}/g; s/\Q${OLD_APP}\E(?![0-9.])/${TAG_VERSION}/g" "$f" 2>/dev/null || true
  done
  echo "文档版本串: $OLD_TAG/$OLD_APP → v$TAG_VERSION/$TAG_VERSION($(echo "$DOC_FILES" | wc -l | tr -d ' ') 个文件)"
fi

# ---------- 1.5.1) 文档版本同步(check-docs 门禁要求 docs/README.md 含最新 tag) ----------
# docs/README.md: 头部版本号 → 最新 tag(否则 check-docs.sh 门禁拒绝)
perl -pi -e "s/最近发布 tag v[0-9.]+/最近发布 tag v${TAG_VERSION}/" docs/README.md
# 官网页面: 版本展示 + 下载链接 tag 路径 → 最新 tag
# 正则必须泛化匹配 vX.Y.Z: 硬编码 v1.3.2 在发 v1.3.3+ 时落空且 || true 静默(2026-12-07 审查 P1)
perl -pi -e "s/v[0-9]+\.[0-9]+\.[0-9]+(\.[0-9]+)?/v${TAG_VERSION}/g" docs/site/官网页面.html 2>/dev/null || true
# 下载链接: URL 路径用 tag(四段) + 桌面资产文件名 = CC-Flash_<tag 去 v>_…(四段, 与
# release.yml 的 CCFLASH_BUILD_VERSION 命名一致; 此前漏同步文件名 → 官网 404, 审查 P1)
perl -pi -e "s|releases/download/v[0-9.]+/|releases/download/v${TAG_VERSION}/|g" docs/site/官网页面.html 2>/dev/null || true
perl -pi -e "s/CC-Flash_[0-9.]+_(aarch64\.dmg|x64\.dmg|x64-setup\.exe)/CC-Flash_${TAG_VERSION}_\$1/g" docs/site/官网页面.html 2>/dev/null || true
# 发布日期随版本同步
perl -pi -e "s/[0-9]{4}-[0-9]{2}-[0-9]{2}( 发布)/$(date +%Y-%m-%d)\$1/" docs/site/官网页面.html 2>/dev/null || true
# README 下载表: 桌面资产名 = CC-Flash_<tag 去 v>_…(与 release.yml 的 CCFLASH_BUILD_VERSION 命名一致),
# APK = CC-Flash-v<tag>-android-arm64-v8a.apk —— 表格文件名不再需要随版本手改
perl -pi -e "s/CC-Flash_[0-9.]+_(aarch64\.dmg|x64\.dmg|x64-setup\.exe)/CC-Flash_${TAG_VERSION}_\$1/g" README.md 2>/dev/null || true
perl -pi -e "s/CC-Flash-v[0-9.]+-android-arm64-v8a\.apk/CC-Flash-v${TAG_VERSION}-android-arm64-v8a.apk/g" README.md 2>/dev/null || true
# README 下载量徽章: per-asset 统计路径随 tag 同步(total 徽章无版本段, 不受影响)
perl -pi -e "s{github/downloads/bdpqlhk/CC-Flash/v[0-9.]+/}{github/downloads/bdpqlhk/CC-Flash/v${TAG_VERSION}/}g" README.md 2>/dev/null || true
# 发版门禁: 上一版本串在文档中必须清零(内容级更新需人工, 不许带旧版本发出去)
if [ -n "$PREV_TAG" ] && [ "$PREV_TAG" != "v$TAG_VERSION" ]; then
  LEFT=""
  for f in $DOC_FILES; do
    # 边界匹配: "1.3.3.1" 含子串 "1.3.3" 但不是残留 —— 前后都不能是数字/点
    if grep -qE "(^|[^0-9.])${OLD_APP_RE}([^0-9.]|$)" "$f" 2>/dev/null || grep -qE "(^|[^0-9.])${OLD_TAG_RE}([^0-9.]|$)" "$f" 2>/dev/null; then
      LEFT="$LEFT $f"
    fi
  done
  if [ -n "$LEFT" ]; then
    echo "✘ 以下文档仍残留上一版本 $PREV_TAG(内容级更新需人工完成后重跑):" >&2
    printf '  %s\n' $LEFT >&2
    exit 1
  fi
fi
# 提交面=替换面=回滚面 三者对称(2026-12-25 深检 P2-5): 否则 tag 树里未提交的
# 文档仍带旧版本串, 残留门禁在 worktree 上检查的结论失真
git add -- ${DOC_FILES:-}
echo "docs/README.md → $(grep -m1 '最近发布 tag' docs/README.md)"
echo "官网页面   → 版本/链接已同步 v${TAG_VERSION}"

# ---------- 2) 提交 ----------
[ -z "$MSG" ] && MSG="release: v$VERSION"
git add -- "${version_files[@]}"
# 按 NUL 分隔扫描目标路径，不把删除或改名前的旧路径当作待发布文件。
# 文件名守卫正则与 guard-common.sh 的 SECRET_KEY_NAME_RE 同一出处(2026-12-24 深检:
# 此处此前内联了一份相同正则, 两处口径会随改动漂移)。
staged_paths() { git diff --cached --no-renames --diff-filter=d --name-only -z; }
staged_paths | (
  shopt -s nocasematch
  while IFS= read -r -d '' f; do
    if [[ "$f" =~ $SECRET_KEY_NAME_RE ]]; then
      printf '✘ 暂存区含敏感文件 %q，请检查暂存内容\n' "$f" >&2
      exit 1
    fi
  done
)
# 私钥内容守卫: 改扩展名(如把 keystore 命名成 .txt)可绕过上面的文件名检查。
# 在暂存区内容里直接扫 PEM 私钥头(仓库为 Public, 一旦推上去即泄露)
# 模式写成字符类而非 ".*": 本文件自身就含这行守卫文本, 用 .* 会把 release.sh
# 自己判成私钥文件(已实测发版被自己拦下)。[A-Z ]* 仍覆盖 RSA/EC/OPENSSH/
# ENCRYPTED 等全部标准 PEM 头, 且不会匹配到本行字面量。
# LS0tLS1CRUdJ[T]i 是 base64("-----BEGIN") 的字面量(类括号防本文件自匹配):
# base64 包裹的 PEM 私钥不会出现明文头, 但其编码必然包含这段前缀
if git grep --cached -IlE "$SECRET_CONTENT_RE"; then
  echo "✘ 暂存文件内容含私钥(PEM/base64 PEM), 已中止"
  exit 1
else
  rc=$?
  [ "$rc" = 1 ] || exit "$rc"
fi
# 二进制 keystore 守卫: JKS 魔数 FE ED FE ED / PKCS12 DER 30 82 / base64 证书 MII /
# base64 编码的 JKS —— 判定逻辑单一出处 guard-common.sh 的 secret_magic_hit
# (与 api-push 同源, 2026-12-24 深检: 此前在 release.sh 内联复制了一份, 两处
# 口径会随改动漂移)。pipefail 的临时关闭由函数内部自理。
staged_paths | while IFS= read -r -d '' f; do
  if reason=$(secret_magic_hit "$f" ":0"); then
    echo "✘ 暂存文件 $f $reason, 已中止" >&2
    exit 1
  fi
done
# 注意: workflow 改动必须经由本脚本提交进 tag —— 手打 tag 会用旧版工作流构建
if git diff --cached --quiet; then
  echo "⚠ 暂无改动可提交(版本号与当前一致且工作树干净, FORCE 也无法凭空造 commit)"
  echo "  同 tag 重建重发可手动:"
  echo "    git tag v$TAG_VERSION"
  echo "    git push origin :refs/tags/v$TAG_VERSION && git push origin v$TAG_VERSION"
  echo "  (先确认 Release 仍为草稿; 或随便提交一处改动后重跑本脚本)"
  exit 1
fi
# commit 失败必须立即退出: 否则后续会把新版本 tag 打在旧代码上发出去
if ! git commit -m "$MSG"; then
  echo "✘ git commit 失败(检查 identity 配置/hook), 已中止 —— 不给旧代码打新版本标签"
  # 注意: 此处 COMMITTED 仍为 0, EXIT trap 会回滚版本文件, 可直接重跑

  exit 1
fi
COMMITTED=1   # 已提交: 后续失败不再回滚版本文件(否则工作区与 HEAD 不一致)
mv -f -- "$candidate" "$index" || { rm -f -- "$candidate"; echo "✘ 提交已创建，无法安装 index（临时锁已清理），请检查 git status"; exit 1; }
export GIT_INDEX_FILE="$index"
trap - EXIT
if [ -n "$RESTORE_DIR" ]; then rm -rf -- "$RESTORE_DIR"; RESTORE_DIR=""; fi

# ---------- 3) 打标签移至门禁后(2026-12-25 深检 P1): 见下方 §2.45 ----------

# ---------- 4) 推送(带重试) ----------
push_retry() {
  local ref="$1" n
  for n in 1 2 3; do
    echo "推送 $ref (第 $n 次)..."
    # 直接用 git push 退出码判定: 经 grep 过滤 "Everything up-to-date" 时,
    # push 实际成功但 grep 退出 1, pipefail 下整条管道误判失败 → 走 fallback
    # 删远端 tag 重推, 重复触发 workflow 并发上传同名资产
    if git push origin "$ref"; then
      return 0
    fi
    echo "  失败, 10 秒后重试..."
    sleep 10
  done
  return 1
}

# 推送顺序: 先 tag 后 main —— main 触发的 CI 的 check-docs 会拉远端 tags 判定最新版本,
# 反序会在 FORCE「删旧 tag→推新 tag」窗口内拉取而判旧版本, 门禁假红(2026-12-07 v1.3.2.3 重发实测)

# ---------- 2.4) 引擎包时序门禁(2026-12-24 深检 P1) ----------
# engine/ 或 protocol/ 相对上一 tag 有源码变更时, 单相发版会把"新引擎文件名 +
# 旧指纹常量"钉进 tag —— 常量在编译期进应用二进制, 发布后无法补救: 桌面端首用
# 共享/投屏时按新文件名下载 404, 组件仓库回填后又因 sha256 不符拒装。
# 必须分两相(见 docs/RELEASING.md §2): 相 1 推 main 等 engine-pack.yml 回填,
# 相 2 确认回填提交进 main 后手动打 tag。
if [ "${RELEASE_NO_TAG:-0}" != "1" ] && [ -n "${PREV_TAG:-}" ]; then
  # 触发条件一: engine/protocol 源码漂移; 条件二: 应用版本变更(引擎包文件名
  # engine-<CARGO 版本>-<平台>.zst 嵌版本, 仅 bump 版本同样需要新引擎包, 否则
  # 公开 Release 首用下载 404 直到 engine-pack 补产 —— 2026-12-25 深检 P2-3)
  # PREV_TAG 取自 git tag, 本身已带 v 前缀(此前误写成 v$PREV_TAG → vv1.3.3.3 必失败)
  PREV_CARGO_VER="$(git show "$PREV_TAG:src-tauri/Cargo.toml" 2>/dev/null | grep -m1 '^version' | sed -E 's/version = "([^"]+)"/\1/')"
  if [ -n "$PREV_CARGO_VER" ] && [ "$EXPECTED_CARGO_VER" != "$PREV_CARGO_VER" ]; then
    ENGINE_DRIFT="(应用版本 $PREV_CARGO_VER → $EXPECTED_CARGO_VER, 引擎包文件名随版本变更)"
  else
    ENGINE_DRIFT=$(git diff --name-only "$PREV_TAG..HEAD" -- engine/ protocol/ 2>/dev/null | head -5)
  fi
  if [ -n "$ENGINE_DRIFT" ]; then
    echo "✘ 检测到引擎侧源码相对 $PREV_TAG 有变更, 单相发版会产出引擎包指纹错位的 tag:" >&2
    printf '  %s\n' $ENGINE_DRIFT >&2
    echo "  发版提交已在本脚本内生成(未推送)。改为直接完成相 1(不打 tag):" >&2
    echo "    git push origin $BRANCH" >&2
    echo "  等 engine-pack.yml 跑完(构建三平台引擎包 → 回填 engine_pack.rs 常量 → 推 Gitee)后," >&2
    echo "  确认 origin/$BRANCH 顶部是回填提交, 再执行相 2:" >&2
    echo "    git fetch origin && git log --oneline origin/$BRANCH -3" >&2
    echo "    git tag v$TAG_VERSION && git push origin v$TAG_VERSION" >&2
    exit 1
  fi
fi

# ---------- 2.5) 分相出口(RELEASE_NO_TAG=1, 2026-12-22 引擎包时序) ----------
# 能力包懒加载后, 应用二进制编译期钉住引擎包指纹(engine_pack.rs 常量), tag 树必须
# 含 engine-pack.yml 的回填提交 —— 版本变更必须分两相:
#   相 1(本出口): 升版本+文档同步+提交+推 main, 不打 tag → engine-pack.yml 自动
#                 构建三平台引擎包/回填常量/推 Gitee
#   相 2(手动):   确认回填提交进 main 后, git tag v$TAG_VERSION && git push origin v$TAG_VERSION
if [ "${RELEASE_NO_TAG:-0}" = "1" ]; then
  if push_retry "$BRANCH"; then
    echo
    echo "✔ main 已推送(相 1/2 完成, 未打 tag)。等 engine-pack.yml 跑完(构建三平台引擎包"
    echo "  → 回填 engine_pack.rs 常量 → 推 Gitee)后, 确认 origin/$BRANCH 顶部是回填提交,"
    echo "  再执行相 2:"
    echo "    git fetch origin && git log --oneline origin/$BRANCH -3"
    echo "    git tag v$TAG_VERSION && git push origin v$TAG_VERSION"
    echo "  (Release 说明与官网部署在发布验证后按 RELEASING.md §4 手动执行)"
    exit 0
  fi
  echo "✘ $BRANCH 推送失败。网络恢复后手动: git push origin $BRANCH"
  exit 1
fi

# ---------- 2.45) 打本地标签(引擎门禁与分相出口全部通过后) ----------
git tag -d "v$TAG_VERSION" >/dev/null 2>&1 || true   # 清理同名本地标签(重发场景; 不存在属正常)
git tag -a "v$TAG_VERSION" -m "v$TAG_VERSION"

if [ "${FORCE_TAG:-0}" = "1" ]; then
  echo "删除远端旧 tag v${TAG_VERSION}，以重新触发构建..."
  git push origin ":refs/tags/v$TAG_VERSION" >/dev/null 2>&1 \
    || gh api -X DELETE "repos/$REPO/git/refs/tags/v$TAG_VERSION" >/dev/null 2>&1 \
    || { echo "✘ 删除远端旧 tag 失败，请手动处理"; exit 1; }
  # 删后复核: 输出被吞掉时"假成功"会让后续 push 全程 already exists
  # (2026-11-27 v1.3.0 重发实测踩坑), 这里 fail-loud。
  # 不走管道: ls-remote 网络失败(exit 128, 输出为空)经 grep 后退出码是 1, 会被误判
  # 成"tag 已删除"(审查 F3); 网络错误必须单独报出来
  if ! remote_left=$(git ls-remote --tags origin "refs/tags/v$TAG_VERSION" 2>&1); then
    echo "✘ 无法确认远端 tag 状态(网络/代理错误), 中止:"
    printf '%s\n' "$remote_left"
    exit 1
  fi
  if [ -n "$remote_left" ]; then
    echo "✘ 远端 tag v$TAG_VERSION 仍存在(删除未生效), 中止以免打出错位 tag"
    echo "  手动恢复(先确认 Release 仍为草稿): git push origin :refs/tags/v$TAG_VERSION && git push origin v$TAG_VERSION"
    exit 1
  fi
fi
if push_retry "v$TAG_VERSION"; then
  echo "✔ 标签已推送, 应已触发构建"
else
  # 不再自动删除远端 tag: 已发布 Release 的资产可能仍指向旧提交, 删 tag 重推
  # 会造成"资产 ≠ tag 代码"。改为尝试直接创建引用; 已存在则明确失败。
  echo "git 通道失败 → 不删除远端旧标签, 尝试创建远程引用..."
  SHA=$(git rev-parse "v$TAG_VERSION")
  gh api -X POST "repos/$REPO/git/refs" -f ref="refs/tags/v$TAG_VERSION" -f sha="$SHA" >/dev/null \
    && echo "✔ 已通过 API 创建远程标签引用" \
    || { echo "✘ 标签创建失败(可能已存在)。为避免覆盖已发布 Release, 未删除远端标签。网络恢复后手动: git push origin v$TAG_VERSION"; exit 1; }
fi

# 最后推当前分支(而非硬编码 main): 在特性分支发版时不会把 main 误推到远端;
# 失败仅 main 落后(tag/Release 构建已就绪), 网络恢复后手动补推即可
push_retry "$BRANCH" || { echo "✘ $BRANCH 推送失败(仅 main 落后)。网络恢复后手动执行: git push origin $BRANCH"; exit 1; }

# ---------- 5) 验证 Actions 触发 ----------
echo
echo "等待 Actions 触发(最多 60 秒)..."
SHA=$(git rev-parse HEAD)
RUN_URL=""
for _ in $(seq 1 12); do
  # 必须按 workflow 过滤: 同一 head_sha 上 CI 与 Release 两个 run 并存(重发场景实测),
  # 不过滤会盯错对象并展示错误 URL(2026-12-07 审查 P2)
  RUN_URL=$(gh api "repos/$REPO/actions/runs?head_sha=$SHA" --jq '.workflow_runs[] | select(.name=="Release 构建") | .html_url' 2>/dev/null | head -1)
  [ -n "$RUN_URL" ] && break
  sleep 5
done

echo
if [ -n "$RUN_URL" ]; then
  echo "🚀 构建已触发: $RUN_URL"
  echo "   预计 15~25 分钟后, v$TAG_VERSION Release 自动挂上 macOS/Windows/Android 产物"
else
  echo "⚠ 未检测到构建触发, 请到 Actions 页确认: https://github.com/$REPO/actions"
  echo "  (若没有运行记录: 检查 Settings → Actions → General 是否 Allow all actions)"
fi
echo
echo "提示: ① iOS 真机包需 Apple 开发者账号(workflow 内有注释模板)"
echo "      ② 仓库为 Public 时, 版本更新检查与对外下载才生效"

# ---------- 6) 官网部署已后置(拍板 C, 2026-12-24) ----------
# 版本/下载链接在本脚本提交前已同步进 docs/site, 但切换公开页面推迟到
# 第 8 节监控确认 Release 公开之后 —— 此前 tag 一推就部署, 构建窗口(25-40 分钟)
# 内官网下载链接指向尚不存在的 Release 资产(404), 构建失败则长期死链。

# ---------- 7) 写入 Release 说明(从 CHANGELOG 提取当前版本条目) ----------
echo
echo "写入 Release 说明..."
RELEASE_NOTES=$(python3 - "$ROOT/CHANGELOG.md" "$TAG_VERSION" "$ROOT/scripts/release-notes-template.md" "$PREV_TAG" <<'PYEOF'
import sys, re, datetime
changelog, ver = open(sys.argv[1], encoding="utf-8").read(), sys.argv[2]
template = open(sys.argv[3], encoding="utf-8").read()
prev_tag = sys.argv[4] if len(sys.argv) > 4 else ""
# 提取 "### 日期 vX.Y.Z 主题" 条目正文(到下一个 ### 或文件尾)
pat = re.compile(r'###\s+[^\n]*' + re.escape(ver) + r'(?![0-9.])[^\n]*\n(.*?)(?=\n### |\Z)', re.S)
m = pat.search(changelog)
if m:
    body = m.group(1).strip()
    head = m.group(0).split("\n")[0]
    highlight = re.sub(r'^###\s+[\d.\-]+\s*', '', head).strip() or f"v{ver} 版本更新"
else:
    body, highlight = "", f"v{ver} 版本更新"
notes = (template
         .replace("{{VERSION}}", ver)
         .replace("{{DATE}}", datetime.date.today().isoformat())
         .replace("{{PREV_TAG}}", prev_tag or "上一版本")
         .replace("{{HIGHLIGHT}}", highlight)
         .replace("{{BODY}}", body if body else "详见 CHANGELOG.md 对应条目。"))
print(notes.strip())
PYEOF
)
if [ -n "$RELEASE_NOTES" ] && [ "$RELEASE_NOTES" != "## $TAG_VERSION" ]; then
  gh release edit "v$TAG_VERSION" --notes "$RELEASE_NOTES" --draft=true 2>/dev/null \
    && echo "✔ Release 说明已写入(草稿态, 构建完成后自动发布)" \
    || echo "⚠ Release 说明写入失败, 请手动更新: gh release edit v$TAG_VERSION"
else
  echo "⚠ CHANGELOG 中未找到 $TAG_VERSION 对应条目, 请手动填写 Release 说明"
fi

# ---------- 8) 后台监控构建 → 成功/失败都只报告(发布由 workflow publish 作业执行) ----------
# 发布红线(见 release.yml 文件头): 草稿→正式唯一入口是 publish 作业。本监控只读,
# 不再代为发布 —— 此处历史上的 --draft=false 曾绕过双绿门禁(2026-12-07 事故链一环)。
echo
echo "后台监控 CI 构建(每 60s 检查, 最长 40 分钟, 只监控不发布)..."
(
  SHA="$(git rev-parse HEAD)"
  RUN_ID=""
  for _ in $(seq 1 8); do
    # 按 workflow 过滤(理由同第 5 节): 盯错 CI run 会误报"构建成功"
    RUN_ID=$(gh api "repos/$REPO/actions/runs?head_sha=$SHA" --jq '.workflow_runs[] | select(.name=="Release 构建") | .id' 2>/dev/null | head -1)
    [ -n "$RUN_ID" ] && break
    sleep 5
  done
  if [ -z "$RUN_ID" ]; then
    echo "[monitor] 未找到 CI run, 跳过自动发布"
    exit 0
  fi
  echo "[monitor] 盯 CI run: $RUN_ID"
  for _ in $(seq 1 40); do
    sleep 60
    STATUS=$(gh api "repos/$REPO/actions/runs/$RUN_ID" --jq '.status' 2>/dev/null || true)
    [ "$STATUS" = "completed" ] && break
  done
  CONCLUSION=$(gh api "repos/$REPO/actions/runs/$RUN_ID" --jq '.conclusion' 2>/dev/null || true)
  if [ "$STATUS" != "completed" ]; then
    echo "[monitor] 40 分钟仍在构建(未完成, 非失败), 请到 Actions 页继续确认: https://github.com/$REPO/actions/runs/$RUN_ID"
  elif [ "$CONCLUSION" = "success" ]; then
    echo "[monitor] 构建成功 ✓ (Release 由 workflow publish 作业发布, 状态请看 Release 页)"
    # 官网部署后置(拍板 C): 等 Release 真正公开再切下载链接, 构建窗口内不再 404
    PUBLISHED=""
    for _ in $(seq 1 20); do
      PUBLISHED=$(gh release view "v$TAG_VERSION" --repo "$REPO" --json isDraft --jq 'if .isDraft then "" else "yes"' 2>/dev/null || true)
      [ "$PUBLISHED" = "yes" ] && break
      sleep 30
    done
    if [ "$PUBLISHED" = "yes" ]; then
      echo "[monitor] Release 已公开, 部署官网..."
      if bash "$ROOT/scripts/deploy-site.sh" "chore: 官网同步 v$TAG_VERSION" >/dev/null 2>&1; then
        echo "[monitor] 官网已部署 ✓"
      else
        echo "[monitor] 官网部署失败, 稍后手动: bash scripts/deploy-site.sh"
      fi
    else
      echo "[monitor] Release 10 分钟内未公开, 官网未切换; publish 完成后手动: bash scripts/deploy-site.sh"
    fi
  else
    echo "[monitor] 构建失败 ($CONCLUSION), 请查看: https://github.com/$REPO/actions/runs/$RUN_ID"
    echo "[monitor] 官网未切换(部署已后置到 Release 公开后), 修复后重跑构建即可"
  fi
) &
MONITOR_PID=$!
echo "[monitor] 监控进程: $MONITOR_PID (只监控不发布)"
