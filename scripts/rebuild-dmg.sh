#!/usr/bin/env bash
# =====================================================================
# CC Flash · 自定义 DMG 安装窗重建
#
# 把 tauri 默认的 Finder 列表式 DMG 重做成 WorkBuddy 风格安装窗:
#   左「CC-Flash.app」+ 弧形箭头 + 右「Applications」+《应用程序打不开怎么办.rtf》
#   背景图与说明文字见 src-tauri/dmg-assets/
#
# 用法:
#   scripts/rebuild-dmg.sh [app路径] [输出dmg路径]
#   默认: host bundle/macos/CC-Flash.app → 同一 bundle 的当前版本 dmg
#
# 流程: 暂存目录(应用+Applications快捷方式+帮助doc+背景) → UDRW 镜像
#       → Finder AppleScript 布局(图标位置/窗口 bounds/背景图)
#       → detach → hdiutil convert ULMO(实测比 UDBZ 小 15%, macOS 11+ 兼容) → verify
# 仅 macOS; CI 的 desktop mac 腿在 tauri-action 之后调用本脚本,
# 随后的「资产名补齐」步骤会自动把新 dmg 推上 Release。
# =====================================================================
set -euo pipefail

[ "$(uname)" = "Darwin" ] || { echo "✘ 仅支持 macOS"; exit 1; }

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

APP="${1:-src-tauri/target/release/bundle/macos/CC-Flash.app}"
APP_NAME="CC Flash.app"
[[ -d "$APP" ]] || { echo "✘ 未找到 $APP"; exit 1; }
if [[ $# -ge 2 ]]; then
  DMG_OUT=$2
else
  base=$(node -p "require('./package.json').version")
  matches=("$(dirname "$(dirname "$APP")")/dmg/CC-Flash_${base}_"*.dmg)
  [[ ${#matches[@]} == 1 && -f "${matches[0]}" ]] || { echo "请指定唯一输出 DMG"; exit 1; }
  DMG_OUT=${matches[0]}
fi

VOL="CC Flash"
ASSETS="$ROOT/src-tauri/dmg-assets"
[ -f "$ASSETS/background.png" ] && [ -f "$ASSETS/应用程序打不开怎么办.rtf" ] \
  || { echo "✘ 缺少 dmg-assets 资产(background.png / 应用程序打不开怎么办.rtf)"; exit 1; }

TMP="$(mktemp -d "$(dirname "$DMG_OUT")/.dmg-build.XXXXXXXX")"
MNT=
cleanup() {
  if [[ -n "$MNT" ]]; then hdiutil detach "$MNT" -force >/dev/null || return 1; fi
  rm -rf "$TMP"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
STAGE="$TMP/$VOL"
RW="$TMP/rw.dmg"
mkdir -p "$STAGE/.background"
# 安装窗内的应用目录名就是 macOS 程序坞/访达显示的名字；构建产物仍叫
# CC-Flash.app，这里复制成 CC Flash.app 放进 DMG。Info.plist 的
# CFBundleDisplayName 已为 CC Flash，但程序坞标题仍取 .app 文件名，
# 所以文件名必须是 CC Flash.app。
ditto "$APP" "$STAGE/$APP_NAME"
# 可执行文件名也改为 "CC Flash"：macOS 本地网络权限弹窗/活动监视器/崩溃日志
# 读取的是 CFBundleExecutable，仅改 .app 目录名和 CFBundleDisplayName 时仍会
# 显示 CC-Flash。改名后必须重新签名，否则签名与文件不匹配。
EXE_OLD="$STAGE/$APP_NAME/Contents/MacOS/CC-Flash"
EXE_NEW="$STAGE/$APP_NAME/Contents/MacOS/CC Flash"
if [ -f "$EXE_OLD" ]; then
  mv "$EXE_OLD" "$EXE_NEW"
fi
/usr/libexec/PlistBuddy -c 'Set :CFBundleExecutable "CC Flash"' "$STAGE/$APP_NAME/Contents/Info.plist"
if [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
  codesign --force --deep --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$STAGE/$APP_NAME"
else
  codesign --force --deep --sign - "$STAGE/$APP_NAME"
fi
# 升级提示：老版本用户机器上可能还有 CC-Flash.app；安装新包后请删除旧包，
# 否则会出现两个 App。新包统一使用 CC Flash.app，LaunchAgent 在新版里
# 重新注册时会写入新路径。
ln -s /Applications "$STAGE/Applications"
cp "$ASSETS/应用程序打不开怎么办.rtf" "$STAGE/"
cp "$ASSETS/background.png" "$STAGE/.background/"
# 挂载卷图标: 自定义镜像不会自动带 .VolumeIcon.icns, 缺了卷会显示通用磁盘
if [ -f "$ASSETS/volume-icon.icns" ]; then
  cp "$ASSETS/volume-icon.icns" "$STAGE/.VolumeIcon.icns"
  command -v SetFile >/dev/null 2>&1 && SetFile -a C "$STAGE" 2>/dev/null || true
fi
# doc 自定义图标: 按用户给的样式图描摹问号轮廓(Material help 形状 + 圆点),
# 纯色 #2196F3 圆盘 + 白问号, 不重绘字形。git 不保存资源 fork, 打包期注入。
# 关键: icns 内的 PNG 必须是 RGBA(8-bit/color type 6)。pngquant 生成的调色板 PNG
# 在 IconServices 里会被解成彩色噪声(2026-11-28 实测"彩虹图标"), iconutil 却照常
# 解析, 容易误判为资源 fork 损坏 —— 故做「限色后转回 RGBA」, 既压体积又不踩坑。
# 档位 32/128/256(256 供 128pt 图标的 2x 屏使用), icns ≈7.4KB。
# fileicon 会重建全部尺寸把 fork 撑到 ≈875KB, 仅作兜底。
if command -v Rez >/dev/null 2>&1 && command -v SetFile >/dev/null 2>&1; then
  python3 "$ROOT/scripts/embed-doc-icon.py" "$ASSETS/doc-icon.icns" "$STAGE/应用程序打不开怎么办.rtf" \
    || { echo "✘ 图标注入失败(doc 使用系统默认图标), 与 verify-dmg.sh 的强校验冲突" >&2; exit 1; }
elif command -v fileicon >/dev/null 2>&1; then
  fileicon set "$STAGE/应用程序打不开怎么办.rtf" "$ASSETS/doc-icon.icns" >/dev/null \
    || { echo "✘ fileicon 设置失败(doc 用系统默认图标), 与 verify-dmg.sh 的强校验冲突" >&2; exit 1; }
else
  echo "✘ 缺少 Rez/SetFile(Xcode CLT), 无法写入 doc 自定义图标(verify-dmg.sh 会失败)" >&2; exit 1
fi
# 源目录里的 .background 是隐藏目录, hdiutil 会带上; 布局信息写进 .DS_Store

echo "==> 创建可写镜像并布局安装窗"
hdiutil create -volname "$VOL" -srcfolder "$STAGE" -ov -format UDRW "$RW" >/dev/null

# hdiutil attach 在 CI runner 上偶发返回空输出/非挂载点（2026-11-30 v1.3.0.4
# x64 实测），原写法只报“挂载失败”看不到原因。这里重试并打印原始输出；
# 挂载成功但解析不到 /Volumes/ 时，按 /dev/disk* 先 detach，避免残留挂载。
attach_rw() {
  local out dev mnt attempt
  for attempt in 1 2 3; do
    if out=$(hdiutil attach -nobrowse -readwrite "$RW" 2>&1); then
      dev=$(printf '%s\n' "$out" | awk '$1 ~ /^\/dev\/disk/ {print $1; exit}')
      mnt=$(printf '%s\n' "$out" | awk 'match($0, /\/Volumes\/.*/) {print substr($0, RSTART); exit}')
      mnt=${mnt%$'\r'}
      if [ -n "$mnt" ] && [ -d "$mnt" ]; then
        printf '%s\n' "$mnt"
        return 0
      fi
      echo "⚠ hdiutil attach 输出未包含有效挂载点（第 ${attempt} 次）：" >&2
      printf '%s\n' "$out" >&2
      [ -n "$dev" ] && hdiutil detach "$dev" -force >/dev/null 2>&1 || true
    else
      echo "⚠ hdiutil attach 失败（第 ${attempt} 次）：" >&2
      printf '%s\n' "$out" >&2
    fi
    sleep 2
  done
  return 1
}

MNT="$(attach_rw)" || { echo "✘ 挂载失败"; exit 1; }
VOL_NAME="$(basename "$MNT")"   # 同名卷冲突时为 "CC Flash 1" 等, AppleScript 按此名定位

# 卷自定义图标位必须设在**挂载后的卷根**上。只对 staging 目录执行 SetFile -a C
# 不会随 hdiutil create 继承到镜像根，卷在桌面/标题栏仍显示通用磁盘图标。
command -v SetFile >/dev/null 2>&1 && SetFile -a C "$MNT" 2>/dev/null || true

# 安装窗布局: 直接写 .DS_Store, 不依赖 Finder。
# 原因: macOS 15 对磁盘映像不再持久化视图设置 —— Finder 里设置窗口/图标/背景后
# 关闭窗口, 镜像里的 .DS_Store 仍是 6KB 空壳(2026-12-05 本机实测), 发出去的安装窗
# 会回到默认布局。模板取自上一版 DMG, 仅更新窗口尺寸/图标与文字大小/图标位置;
# 背景别名按当前挂载卷重新生成(旧别名跨卷可能失效)。
echo "==> 写入安装窗布局(.DS_Store)"
PYTHONDONTWRITEBYTECODE=1 python3 - "$MNT" "$ROOT/src-tauri/dmg-assets/ds-store-template" "$ROOT/scripts/vendor" <<'PYEOF'
import os, sys
mnt, template, vendor = sys.argv[1], sys.argv[2], sys.argv[3]
sys.path.insert(0, vendor)
from ds_store import DSStore
import mac_alias
old = DSStore.open(template, "r")
bwsp = dict(old['.']['bwsp'])
icvp = dict(old['.']['icvp'])
old.close()
bwsp['WindowBounds'] = '{{120, 160}, {640, 508}}'
icvp['iconSize'] = 128.0
icvp['textSize'] = 16.0
# 关闭 QuickLook 图标预览: 预览路径会用较低分辨率缓存, 大图标边缘发虚
icvp['showIconPreview'] = False
icvp['backgroundImageAlias'] = mac_alias.Alias.for_file(
    os.path.join(mnt, ".background", "background.png")).to_bytes()
ds_path = os.path.join(mnt, ".DS_Store")
ds = DSStore.open(ds_path, "w+")
ds['.']['bwsp'] = bwsp
ds['.']['icvp'] = icvp
ds['CC Flash.app']['Iloc'] = (121, 96)
ds['Applications']['Iloc'] = (503, 96)
ds['应用程序打不开怎么办.rtf']['Iloc'] = (480, 372)
ds.close()
# 回读校验: 布局必须真的写入, 否则宁可失败也不发布默认窗口
chk = DSStore.open(ds_path, "r")
bounds = chk['.']['bwsp']['WindowBounds']
chk.close()
assert '640' in bounds and '508' in bounds, f".DS_Store 布局未生效: {bounds}"
print("布局已写入:", bounds)
PYEOF

echo "==> 布局完成, 压缩为 ULMO(LZMA)"
# 卸载失败直接转换会得到缺布局/失败的镜像: 重试并 force, 仍失败就报错退出。
# 但 Finder/系统可能在布局过程中已把卷卸载：此时 MNT 路径消失，hdiutil 会报
# "No such file or directory"，这不是失败，按已卸载处理即可（2026-11-30
# v1.3.1 x64 实测踩到）。
detach_udrw() {
  local mnt="$1" out attempt
  for attempt in 1 2 3; do
    if [ ! -d "$mnt" ]; then
      return 0
    fi
    if out=$(hdiutil detach "$mnt" 2>&1); then
      return 0
    fi
    if [ ! -d "$mnt" ]; then
      return 0
    fi
    if out=$(hdiutil detach "$mnt" -force 2>&1); then
      return 0
    fi
    if [ ! -d "$mnt" ]; then
      return 0
    fi
    echo "⚠ hdiutil detach 失败（第 ${attempt} 次）：$out" >&2
    sleep 1
  done
  return 1
}

detach_udrw "$MNT" || {
  echo "✘ 无法卸载 $MNT, 中止"
  hdiutil info | grep -A3 -B1 "$MNT" >&2 || true
  exit 1
}
MNT=
# ULMO(LZMA) 实测比 UDBZ(zlib) 小 ~15%(同一 .app: 3.40MB → 2.90MB);
# 兼容 macOS 10.11+ (本项目 min 11.0), 挂载解压略慢 1s, 完全可接受。
hdiutil convert "$RW" -format ULMO -o "$TMP/final.dmg" >/dev/null
bash scripts/verify-dmg.sh "$TMP/final.dmg"
mv -f "$TMP/final.dmg" "$DMG_OUT"
echo "✔ 安装窗重建完成: $DMG_OUT ($(du -h "$DMG_OUT" | cut -f1))"
