#!/usr/bin/env bash
# 产物体积预算门禁(只读): 校验最新公开 Release 的每个资产不超过阈值。
# 防回退: 功能迭代把安装包撑回去时, 本门禁在 CI(每次 Release 后 + 每日)直接报红。
# 阈值基线(2026-12-14, share-v6 + phone-mirror 全功能包):
# APK 8.77MB / dmg 11.58MB(ULMO) / exe 以 Windows CI 实测后收紧。
# DMG 预算保留约 1.9MB 签名和架构差异余量, 同时阻止退回未压缩的 23MB 形态。
set -euo pipefail
REPO="${GITHUB_REPOSITORY:-bdpqlhk/CC-Flash}"
APK_MAX_MB=9.6
DMG_MAX_MB=13.5
EXE_MAX_MB=10.0

# set -e 下 gh 404(无 Release)/API 抖动会直接终止: 显式区分并跳过(第二轮深检 P3)
if ! TAG=$(gh api "repos/$REPO/releases/latest" --jq .tag_name 2>/dev/null); then
  echo "无最新公开 Release 或 API 暂不可用, 跳过体积门禁"
  exit 0
fi
if [ -z "$TAG" ] || [ "$TAG" = "null" ]; then
  echo "无最新公开 Release, 跳过体积门禁"
  exit 0
fi

echo "== 体积预算门禁 ($TAG) =="
if gh api "repos/$REPO/releases/tags/$TAG" --jq '.assets[] | .name + " " + (.size|tostring)' |
   awk -v a="$APK_MAX_MB" -v d="$DMG_MAX_MB" -v e="$EXE_MAX_MB" '
     { s=$2/1048576; max=""
       if      ($1 ~ /\.apk$/) max=a
       else if ($1 ~ /\.dmg$/) max=d
       else if ($1 ~ /\.exe$/) max=e
       else next
       printf "%-52s %8.2f MB  上限 %5.1f MB%s\n", $1, s, max, (s>max ? "  ✘ 超限" : "")
       if (s>max) { printf "::error::%s 体积 %.2f MB 超过预算 %.1f MB\n", $1, s, max; bad=1 }
     }
     END { exit bad ? 1 : 0 }'; then
  echo "✔ 体积门禁通过"
else
  echo "✘ 体积门禁未通过(见上方超限项)"
  exit 1
fi
