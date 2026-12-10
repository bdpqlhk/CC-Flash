#!/usr/bin/env bash
# 产物体积预算门禁(只读): 校验最新公开 Release 的每个资产不超过阈值。
# 防回退: 功能迭代把安装包撑回去时, 本门禁在 CI(每次 Release 后 + 每日)直接报红。
# 阈值基线(2026-12-10, v1.3.2.5 实测): APK 8.77MB / dmg 2.93~3.19MB(ULMO) / exe 2.78MB。
# dmg 已按计划收紧: 3.3MB(实测 3.19 距上限 3.4%, 再涨会提前报警)。
set -euo pipefail
REPO="${GITHUB_REPOSITORY:-bdpqlhk/CC-Flash}"
APK_MAX_MB=9.6
DMG_MAX_MB=3.3
EXE_MAX_MB=3.0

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
