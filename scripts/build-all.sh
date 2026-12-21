#!/usr/bin/env bash
# =====================================================================
# CC Flash · 四端打包脚本 (macOS 入口)
#
# 用法:
#   ./build-all.sh mac       # macOS 桌面包 (.app + .dmg)
#   ./build-all.sh win       # Windows 包 (需在 Windows 上跑, 本脚本会给出指引)
#   ./build-all.sh android   # Android APK [debug]
#   ./build-all.sh ios       # iOS (真机包需签名, 详见提示)
#   ./build-all.sh all       # mac + android(+Windows 指引) 依次打包; iOS 需显式 ios 目标
#
# 可选: 第二参数 debug  → android/ios 构建调试包(免签名, 可直接安装)
#   例: ./build-all.sh android debug
#
# 各端前置条件(脚本会逐项检查, 缺什么提示什么):
#   通用:   Node 18+ / Rust 1.77+(rustup) / 项目已 npm install
#   mac:    Xcode Command Line Tools
#   win:    必须在 Windows 机器上运行 scripts/build-windows.ps1
#           (或使用 GitHub Actions 的 windows-latest)
#   android: Android Studio(SDK+NDK) + JDK 17, 环境变量
#           ANDROID_HOME / NDK_HOME / JAVA_HOME
#           rustup target add aarch64-linux-android
#   ios:    Xcode 15+(完整版, 含 iOS SDK)
#           rustup target add aarch64-apple-ios aarch64-apple-ios-sim
#           真机包需 Apple 开发者账号签名; 免签名可用 debug 包/模拟器
#           ⚠ 当前 iOS 尚未交付: gen/apple 工程/本地网络权限(NSLocalNetworkUsageDescription、
#             Bonjour)/open_url 等壳能力均未适配, 本入口仅用于后续适配
# =====================================================================
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TARGET="${1:-all}"
VARIANT="${2:-release}"          # release | debug (仅 android/ios 有效)
FAIL=0
WIN_SKIPPED=0                    # all 目标下 Windows 无法本机构建: 结束时不得再报"全部完成"

log()  { echo -e "\n\033[1;34m==== $* ====\033[0m"; }
ok()   { echo -e "\033[1;32m✔ $*\033[0m"; }
warn() { echo -e "\033[1;33m⚠ $*\033[0m"; }
die()  { echo -e "\033[1;31m✘ $*\033[0m"; FAIL=1; }

need() { command -v "$1" >/dev/null 2>&1 && ok "已安装: $1" || die "缺少: $1 ($2)"; }

has_target() { rustup target list --installed 2>/dev/null | grep -q "^$1$"; }

ensure_dist_frontend() {
  log "构建前端 (vite → dist/)"
  npm run build || { die "前端构建失败"; return 1; }
}

# ---------------------------------------------------------------- mac
build_mac() {
  log "macOS 桌面包"
  need node "https://nodejs.org"
  need cargo "https://rustup.rs"
  ensure_dist_frontend || return 1
  # 保持分架构双包: Apple Silicon 与 Intel 各一个 dmg, 单包约为 universal 的一半
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    has_target "$t" || { warn "添加 Rust 目标: rustup target add $t"; rustup target add "$t" || die "rustup target 添加失败: $t"; }
    npm run tauri -- build --target "$t" --features share-v6,phone-mirror,mirror-harmony,mirror-airplay --bundles app ||
      { die "macOS 打包失败: $t"; return 1; }
    # 与 CI 对齐: 重建自定义安装窗(应用+箭头+应用程序+帮助 doc)。
    # 旧脚本直接打印 tauri 默认 DMG, 本地产物与 Release 产物不一致。
    local bundle="src-tauri/target/$t/release/bundle" arch=x64 base dmg
    [[ "$t" == aarch64-* ]] && arch=aarch64
    base=$(node -p "require('./package.json').version") || { die "无法读取版本"; return 1; }
    dmg="$bundle/dmg/CC-Flash_${base}_${arch}.dmg"
    mkdir -p "$bundle/dmg" && bash scripts/rebuild-dmg.sh "$bundle/macos/CC-Flash.app" "$dmg" ||
      { die "DMG 创建或校验失败: $dmg"; return 1; }
    ok "产物: $dmg"
  done
}

# ---------------------------------------------------------------- win
build_win() {
  log "Windows 包"
  if [[ "$(uname -s)" == MINGW* || "$(uname -s)" == CYGWIN* ]]; then
    # ps1 失败必须计入 FAIL: 否则 all 目标下 Windows 打包挂了仍打印"全部完成"并 exit 0
    powershell -ExecutionPolicy Bypass -File scripts/build-windows.ps1 || die "Windows 打包失败"
    return
  fi
  WIN_SKIPPED=1
  warn "Windows 包无法在 macOS/Linux 上交叉编译(需 MSVC + WebView2 SDK)。两种方式:"
  echo "  1) 把项目拷到 Windows 机器, 执行: powershell -File scripts/build-windows.ps1"
  echo "     前置: Node 18+ / rustup(MSVC 工具链) / Visual Studio Build Tools(C++ 工作负载) / Windows 10+ (自带 WebView2)"
  echo "  2) 用 GitHub Actions: 推送仓库后建 windows-latest 工作流调用同一 ps1"
}

# ------------------------------------------------------------ android
build_android() {
  log "Android APK ($VARIANT)"
  need node "https://nodejs.org"
  need cargo "https://rustup.rs"
  [[ -n "${JAVA_HOME:-}" ]] || warn "未设 JAVA_HOME (JDK 17), 若失败请安装 Android Studio 并配置"
  # 缺 SDK 时立即终止本目标: die 只置 FAIL 不退出, 继续跑 rustup/构建会级联出一堆误导性报错
  [[ -n "${ANDROID_HOME:-}" || -n "${ANDROID_SDK_ROOT:-}" ]] || { die "未设 ANDROID_HOME —— 请先安装 Android Studio 并在 shell 配置 ANDROID_HOME/NDK_HOME"; return 1; }
  # 只发 arm64-v8a 单包: 覆盖 Android 7.0+（minSdk 24）主流 64 位机型, 减少产物数量
  t=aarch64-linux-android
  has_target "$t" || { warn "添加 Rust 目标: rustup target add $t"; rustup target add "$t" || die "rustup target 添加失败: $t"; }

  # 首次使用初始化 Android 工程
  if [[ ! -d src-tauri/gen/android ]]; then
    log "初始化 Android 工程 (首次)"
    npm run tauri android init || die "android init 失败"
    warn "已生成 src-tauri/gen/android —— 应用名/图标/签名可在其中调整"
  fi

  ensure_dist_frontend || return 1
  # 与 CI 同口径: 四段 tag 的构建号由 CCFLASH_BUILD_VERSION 注入; 本地
  # 未设置时回退 Cargo 三段版本, 至少保证 versionName 不是写死的 1.0。
  APP_VER=$(grep -m1 '^version' src-tauri/Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')
  export CCFLASH_BUILD_VERSION="${CCFLASH_BUILD_VERSION:-$APP_VER}"
  local apk
  local -a args=(--apk --target aarch64)
  if [[ "$VARIANT" == "debug" ]]; then
    args+=(--debug)
  elif [[ "$VARIANT" == "release" ]]; then
    # 本地 release 也必须用发布证书: 缺证书时 AGP 会产出 *-unsigned.apk,
    # 不可安装/不可覆盖升级; 旧脚本仍打印"release 产物"并成功退出
    for v in CC_KEYSTORE_PATH CC_KEYSTORE_PASSWORD CC_KEY_ALIAS CC_KEY_PASSWORD; do
      eval "val=\${$v:-}"
      [[ -n "$val" ]] || { die "release 构建缺少 $v —— 会产出 unsigned APK; 请配置 CC_KEYSTORE_*，或改用 ./build-all.sh android debug"; return 1; }
    done
  else
    die "Android 构建类型必须是 debug 或 release: $VARIANT"; return 1
  fi
  node scripts/android-apk.mjs clean "$VARIANT" || { die "清理旧 APK 失败"; return 1; }
  npm run tauri android build "${args[@]}" || { die "Android $VARIANT 构建失败"; return 1; }
  apk=$(node scripts/android-apk.mjs select "$VARIANT") || { die "无法确认本次 APK"; return 1; }
  ok "产物($VARIANT apk): $apk"
  if [[ "$VARIANT" == "release" ]]; then
    warn "上架应用市场需正式签名: gen/android/app/build.gradle.kts 读取 CC_KEYSTORE_*；或使用 Google Play 应用签名"
  fi
}

# ---------------------------------------------------------------- ios
build_ios() {
  log "iOS ($VARIANT)"
  # 当前仓库没有 gen/apple、描述文件、multicast entitlement 与后台模式；
  # 直接跑 tauri ios build 会生成一个无法发现设备/无法后台运行/未签名的半成品。
  # 明确阻断，避免把“能编译”误当成“可交付的 iOS 原生包”。
  if [[ "${CCFLASH_IOS_EXPERIMENTAL:-0}" != "1" ]]; then
    die "iOS 原生包当前未交付（无 gen/apple/签名/multicast/后台模式）。请使用 iOS Safari 访问电脑网页版；仅在明确做 iOS 适配时设置 CCFLASH_IOS_EXPERIMENTAL=1"
    return 1
  fi
  [[ "$(uname -s)" == Darwin ]] || { die "iOS 打包只能在 macOS 上进行"; return 1; }
  need xcodebuild "App Store 安装完整版 Xcode (含 iOS SDK)"
  need cargo "https://rustup.rs"
  for t in aarch64-apple-ios aarch64-apple-ios-sim; do
    has_target "$t" || { warn "添加 Rust 目标: rustup target add $t"; rustup target add "$t" || die "rustup target 添加失败: $t"; }
  done

  if [[ ! -d src-tauri/gen/apple ]]; then
    log "初始化 iOS 工程 (首次)"
    npm run tauri ios init || die "ios init 失败"
    warn "已生成 src-tauri/gen/apple —— 真机签名需在 Xcode 中为两个 target 选择 Developer Team"
  fi
  # 局域网 HTTP 客户端所需 Info.plist 权限: 本地网络用途说明 + ATS 仅放行本地网络。
  # 没有这两项时 iOS 14+ 会拦掉对电脑地址的请求, 表现为"连不上"。
  if [[ -x /usr/libexec/PlistBuddy ]]; then
    while IFS= read -r plist; do
      /usr/libexec/PlistBuddy -c "Add :NSLocalNetworkUsageDescription string 'CC Flash 需要访问局域网以连接电脑端文件服务'" "$plist" 2>/dev/null || true
      /usr/libexec/PlistBuddy -c "Add :NSAppTransportSecurity dict" "$plist" 2>/dev/null || true
      /usr/libexec/PlistBuddy -c "Add :NSAppTransportSecurity:NSAllowsLocalNetworking bool true" "$plist" 2>/dev/null || true
    done < <(find src-tauri/gen/apple -name Info.plist -type f 2>/dev/null)
  fi
  warn "iOS 尚未交付: Info.plist 本地网络权限已自动补, 但仍需 Apple 开发者账号签名、"
  warn "NSBonjourServices/壳能力(open_url 等)适配; 当前构建产物仅供适配调试, 不作为正式发布包"

  ensure_dist_frontend || return 1
  if [[ "$VARIANT" == "debug" || "$VARIANT" == "sim" ]]; then
    npm run tauri ios build -- --target aarch64-apple-ios-sim --debug || { die "iOS 模拟器构建失败"; return 1; }
    ok "产物(模拟器): src-tauri/target/aarch64-apple-ios-sim/debug/ —— 可用 Xcode 或 模拟器 安装运行"
  else
    npm run tauri ios build -- --target aarch64-apple-ios || { die "iOS 真机构建失败(多为未签名)"; return 1; }
    ok "产物: src-tauri/target/aarch64-apple-ios/release/bundle/ios/*.ipa"
    warn "真机安装: Xcode → gen/apple 工程 → 两个 target 选 Team → 或使用 altstore/自签工具安装未签名 ipa 需自有证书"
  fi
  warn "若构建在签名一步失败: 用 Xcode 打开 src-tauri/gen/apple/CC-Flash.xcworkspace,"
  warn "为 CC-Flash 与 CC-Flash_iOS 两个 target 设置 Signing Team 后重新执行。"
}

# ---------------------------------------------------------------- main
case "$TARGET" in
  mac)     build_mac ;;
  win)     build_win ;;
  android) build_android ;;
  ios)     build_ios ;;
  all)     build_mac; build_android; build_win ;;
           # iOS 尚未交付(无 gen/apple / Info.plist 本地网络权限 / 签名), 需显式 ios 目标

  *) echo "用法: $0 [mac|win|android|ios|all] [debug]"; exit 1 ;;
esac

echo
if [[ $FAIL -ne 0 ]]; then
  die "存在失败项, 请回看上方日志"
  exit 1
elif [[ $WIN_SKIPPED -eq 1 && "$TARGET" == "all" ]]; then
  # all 声称覆盖四端: Windows 未构建就不能打印"全部完成"(曾因此误报成功)
  warn "已完成当前平台目标; Windows 包未构建(需 Windows 或 CI, 见上方指引)"
  exit 1
else
  ok "全部完成 🎉"
fi
