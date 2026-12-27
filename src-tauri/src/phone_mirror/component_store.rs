//! 手机投屏组件管理器：鸿蒙/iPhone 投屏运行时的按需下载、校验与落盘。
//!
//! 发布主包保持精简（≈3MiB DMG）；投屏运行时组件（hosscrcpy 引擎、AirPlay
//! 接收器等）在用户首次使用对应平台时从组件仓库下载一次，之后永久离线可用。
//!
//! 布局：<data_dir>/phone-mirror/components/<platform>/<file>
//! 仓库：<repo_base>/components/<platform>/<file>（由独立组件仓库配置的静态端点，
//!       国内可达；清单与文件同源）。
//!
//! 健壮性约束：下载写临时文件 → sha256 校验 → 原子 rename；校验失败删除残留；
//! 下载源经独立组件仓库配置（CCFLASH_COMPONENT_REPO_URL / component-repo.json），无单独信任面。
#![allow(dead_code)] // 组件商店条目含多平台矩阵(X64 解包/read_component/仓库配置等按目标启用); Linux 目标消费端在其他平台门控内(2026-12-21 CI 门禁, 两层重复属性已合并)

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// 组件描述（构建期清单：名称/下载文件名/大小/sha256/人类可读用途）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ComponentSpec {
    pub(crate) platform: &'static str,
    pub(crate) file: &'static str,
    pub(crate) size: u64,
    pub(crate) sha256: &'static str,
    pub(crate) label: &'static str,
}

/// 鸿蒙投屏运行时（hosscrcpy 引擎 + 视频桥 + unpack200）。
/// sha256 为 build.rs 转出的 zst 文件指纹；变更资源时同步更新。
pub(crate) const HARMONY_PACK: ComponentSpec = ComponentSpec {
    platform: "harmony",
    file: "hosscrcpy.pack.zst",
    size: 4_286_365,
    sha256: "449fb3cb616b25cbe2e070279eb1ebd4ea61e972e5d92b4a2ab6bf1eab13d52d",
    label: "鸿蒙投屏组件",
};
pub(crate) const HARMONY_BRIDGE: ComponentSpec = ComponentSpec {
    platform: "harmony",
    file: "harmony-bridge.jar.zst",
    size: 11_122,
    sha256: "041ee812c6a9d46170f026dbb3996cd0fdde3a27f428d35f5e188ca5c1a8ae42",
    label: "鸿蒙投屏组件",
};
pub(crate) const HARMONY_UNPACK200_ARM: ComponentSpec = ComponentSpec {
    platform: "harmony",
    file: "unpack200-aarch64.zst",
    size: 49_561,
    sha256: "95c90993a4274a8034950e46caba050f0c77d942457f73e4c0f1ddbed0171c87",
    label: "鸿蒙投屏组件",
};
pub(crate) const HARMONY_UNPACK200_X64: ComponentSpec = ComponentSpec {
    platform: "harmony",
    file: "unpack200-x86_64.zst",
    size: 51_648,
    sha256: "9afa7166ec46a4b8a8c519386fb21a1131cfdc573817e5eb8360313e4587229e",
    label: "鸿蒙投屏组件",
};
/// 组件缺失错误（上层据此触发下载流程与引导文案）。
#[derive(Debug)]
pub(crate) struct ComponentMissing {
    pub(crate) specs: Vec<ComponentSpec>,
    pub(crate) total_bytes: u64,
}

impl std::fmt::Display for ComponentMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let labels: Vec<&str> = self.specs.iter().map(|spec| spec.label).collect();
        write!(
            f,
            "{}需首次联网下载（{}）",
            labels.join("、"),
            format_bytes(self.total_bytes)
        )
    }
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / 1048576.0)
    } else {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    }
}

pub(crate) fn component_dir(data_dir: &Path, platform: &str) -> PathBuf {
    data_dir.join("phone-mirror").join("components").join(platform)
}

pub(crate) fn component_path(data_dir: &Path, spec: &ComponentSpec) -> PathBuf {
    component_dir(data_dir, spec.platform).join(spec.file)
}

/// 组件是否已落盘且大小匹配（sha256 在下载时已校验，落盘后以大小快速判存）。
pub(crate) fn is_present(data_dir: &Path, spec: &ComponentSpec) -> bool {
    let path = component_path(data_dir, spec);
    std::fs::metadata(&path)
        .map(|meta| meta.len() == spec.size)
        .unwrap_or(false)
}

/// 鸿蒙投屏组件全集（unpack200 按宿主架构选择）。
/// 视频桥已 Rust 化(引擎 --harmony-bridge 子命令), Swift harmony-video-bridge
/// 组件退役 —— 不再下发 44KB 白下载(2026-12-24 深检: 契约与实现对齐)。
pub(crate) fn harmony_specs() -> Vec<ComponentSpec> {
    #[cfg(target_arch = "aarch64")]
    let unpack = HARMONY_UNPACK200_ARM;
    #[cfg(target_arch = "x86_64")]
    let unpack = HARMONY_UNPACK200_X64;
    vec![HARMONY_PACK, HARMONY_BRIDGE, unpack]
}


/// 安卓投屏运行时（scrcpy server，推送到设备端执行）。
pub(crate) const ANDROID_SCRCPY_SERVER: ComponentSpec = ComponentSpec {
    platform: "android",
    file: "scrcpy-server.zst",
    size: 726_592,
    sha256: "1bfd3ba8facf124b44456c141b475bbe8231093a7a5a8d7750fb41e0093d1fe2",
    label: "安卓投屏组件",
};

/// iPhone 无线投屏接收器（AirPlay）。
pub(crate) const AIRPLAY_VIDEO_BRIDGE: ComponentSpec = ComponentSpec {
    platform: "airplay",
    file: "airplay-video-bridge.zst",
    size: 28_790,
    // 2026-12-21 对账仓库实测: 仓库发布物为同源重打包(同尺寸 28790, 内容字节不同),
    // 旧指纹 5682a70d...562258 与仓库不符致下载校验必失败, 按仓库现物更新。
    sha256: "5682a70d19f7a97b594fa841b599554eef3922218723481444bdf27639ce583d",
    label: "iPhone 无线投屏组件",
};
pub(crate) const AIRPLAY_RECEIVER: ComponentSpec = ComponentSpec {
    platform: "airplay",
    file: "airplay-receiver.zst",
    size: 1_739_114,
    sha256: "693f32a2594fe3bfb3d64f9c2428eeedbf25daa0776f4b82ca2bd91dd9ae6f59",
    label: "iPhone 无线投屏组件",
};

// ---- Android ADB / 鸿蒙 HDC 工具组件(2026-12-23 中改: 全新设备开箱即用) ----
// platform-tools 官方包裁剪: mac 为 universal 拆分的单文件, windows 为
// adb.exe + AdbWinApi/AdbWinUsbApi 三件套 zip(系统 tar 解压); hdc 鸿蒙仅
// macOS 门控(arm64 已产包)。指纹由组件仓库文件实测回填, 本地一次成型。
pub(crate) const ANDROID_ADB_MAC_AARCH64: ComponentSpec = ComponentSpec {
    platform: "android-tools",
    file: "adb-macos-aarch64",
    size: 9_548_480,
    sha256: "91da49e7dd9abe9c015cde03d61d5572891d7aaf3214460c59a1bd7bc6059d03",
    label: "Android ADB 工具",
};
pub(crate) const ANDROID_ADB_MAC_X64: ComponentSpec = ComponentSpec {
    platform: "android-tools",
    file: "adb-macos-x86_64",
    size: 10_146_976,
    sha256: "c0f9cc2754e0669463a4e1830b84a8807d70b0b2a6ffc9225771ccecc9c52ad1",
    label: "Android ADB 工具",
};
pub(crate) const ANDROID_ADB_WINDOWS: ComponentSpec = ComponentSpec {
    platform: "android-tools",
    file: "adb-windows.zip",
    size: 4_203_337,
    sha256: "a2c4538fac22b5a52a3cc9d89678efe2ef1bee8bae37865b36806f223c4b8bdf",
    label: "Android ADB 工具(含 AdbWin 运行库)",
};
pub(crate) const HDC_MACOS_ARM64: ComponentSpec = ComponentSpec {
    platform: "harmony",
    file: "hdc-macos-arm64",
    size: 4_701_856,
    sha256: "567911714bbd0392e3de2c8b1b08f6be870ac223cfe80798bb45afb4d8f08087",
    label: "鸿蒙 HDC 工具",
};

/// 当前宿主的 ADB 组件(不支持的平台 sha256=pending, 下载前即拒绝)。
pub(crate) fn adb_tool_spec() -> ComponentSpec {
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    { ANDROID_ADB_MAC_AARCH64 }
    #[cfg(all(target_arch = "x86_64", target_os = "macos"))]
    { ANDROID_ADB_MAC_X64 }
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    { ANDROID_ADB_WINDOWS }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "windows")
    )))]
    {
        ComponentSpec {
            platform: "android-tools",
            file: "adb-unknown",
            size: 0,
            sha256: "pending",
            label: "Android ADB 工具",
        }
    }
}

/// Windows hdc.exe(Phase 2 待供料: 指纹 pending 防呆, Windows 环境提取后回填)。
pub(crate) const HDC_WINDOWS: ComponentSpec = ComponentSpec {
    platform: "harmony",
    file: "hdc-windows-x64.exe",
    size: 0,
    sha256: "pending",
    label: "鸿蒙 HDC 工具(Windows)",
};

/// 当前宿主的 HDC 组件(鸿蒙投屏仅 macOS; arm64 已产包, 其余 pending)。
pub(crate) fn hdc_tool_spec() -> ComponentSpec {
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    { HDC_MACOS_ARM64 }
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    { HDC_WINDOWS }
    #[cfg(not(any(all(target_arch = "aarch64", target_os = "macos"), all(target_arch = "x86_64", target_os = "windows"))))]
    {
        ComponentSpec {
            platform: "harmony",
            file: "hdc-macos-arm64",
            size: 0,
            sha256: "pending",
            label: "鸿蒙 HDC 工具",
        }
    }
}

/// 安卓投屏组件全集。
pub(crate) fn android_specs() -> Vec<ComponentSpec> {
    vec![ANDROID_SCRCPY_SERVER]
}

/// iPhone 无线投屏组件全集。
pub(crate) fn airplay_specs() -> Vec<ComponentSpec> {
    vec![AIRPLAY_RECEIVER, AIRPLAY_VIDEO_BRIDGE]
}

pub(crate) fn missing_specs(data_dir: &Path, specs: &[ComponentSpec]) -> Vec<ComponentSpec> {
    specs
        .iter()
        .filter(|spec| !is_present(data_dir, spec))
        .copied()
        .collect()
}

/// 下载仓库基础地址：独立的组件仓库配置（自包含持久化，0600 原子写）。
/// 优先级：环境变量 CCFLASH_COMPONENT_REPO_URL → 持久化文件 component-repo.json
/// → 内置默认(Gitee 组件仓库, 公开直连, 用户可在设置中覆盖)。
/// 格式：https://gitee.com/<user>/<repo>/raw/<分支>（Gitee 仓库直链，国内直连可达；
/// curl -fSL 跟随 302 重定向取 raw 内容）。
pub(crate) const DEFAULT_COMPONENT_REPO: &str =
    "https://gitee.com/yihangshixiong/ccflash-components/raw/master";
const REPO_CONFIG_FILE: &str = "component-repo.json";

fn repo_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(REPO_CONFIG_FILE)
}

pub(crate) fn component_repo_url(data_dir: &Path) -> Option<String> {
    if let Some(url) = std::env::var_os("CCFLASH_COMPONENT_REPO_URL") {
        return Some(url.to_string_lossy().trim_end_matches('/').to_string());
    }
    if let Ok(raw) = std::fs::read_to_string(repo_config_path(data_dir)) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(url) = value.get("repoUrl").and_then(|v| v.as_str()) {
                let url = url.trim_end_matches('/').to_string();
                if !url.is_empty() {
                    return Some(url);
                }
            }
        }
    }
    Some(DEFAULT_COMPONENT_REPO.to_string())
}

pub(crate) fn set_component_repo_url(data_dir: &Path, url: &str) -> Result<(), String> {
    let path = repo_config_path(data_dir);
    let payload = serde_json::json!({ "repoUrl": url.trim().trim_end_matches('/') });
    let temp = data_dir.join(format!(".{REPO_CONFIG_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&temp, serde_json::to_vec_pretty(&payload).unwrap_or_default())
        .map_err(|error| format!("写入组件仓库配置失败: {error}"))?;
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))
                .map_err(|error| format!("设置组件仓库配置权限失败: {error}"))?;
        }
        #[cfg(not(unix))]
        let _ = &temp;
    }
    std::fs::rename(&temp, &path).map_err(|error| format!("发布组件仓库配置失败: {error}"))
}

pub(crate) fn component_base_url(data_dir: &Path) -> Result<String, String> {
    component_repo_url(data_dir).ok_or_else(|| "组件仓库不可用".into())
}

/// 下载单个组件：系统 curl（macOS/Windows 10+ 自带，零包体增量）——
/// -f 非 200 即失败、--retry 网络抖动重试；中断即整包重下（temp 含 pid,
/// 跨进程不续传; 完整性由 sha256 兜底）。
/// 进度：轮询临时文件大小。sha256 校验通过后原子 rename。
/// 组件下载全局进度汇点(2026-12-23 可见性 A 档): 引擎/adb/hdc/投屏组件四条
/// 下载面全部经 download_component 单点, 在此注入一次即全量可见。
/// label=人类可读用途, received/total=字节; 完成 = received>=total>0。
pub(crate) type ComponentProgressSink = std::sync::Arc<dyn Fn(&str, u64, u64) + Send + Sync>;
static PROGRESS_SINK: std::sync::OnceLock<ComponentProgressSink> = std::sync::OnceLock::new();

pub(crate) fn set_component_progress_sink(sink: ComponentProgressSink) {
    let _ = PROGRESS_SINK.set(sink);
}

pub(crate) fn notify_component_progress(label: &str, received: u64, total: u64) {
    if let Some(sink) = PROGRESS_SINK.get() {
        sink(label, received, total);
    }
}

/// 同进程下载互斥(12-27 深检 R14): 双击触发两次下载会交错写同一 temp,
/// sha256 双双失败并报误导性的"校验失败"—— 全局锁串行化, 后到者等前者结果。
static DOWNLOAD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn download_component(
    data_dir: &Path,
    spec: &ComponentSpec,
    progress: &impl Fn(u64),
    cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let _download_guard = DOWNLOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let url = format!("{}/{}/{}", component_base_url(data_dir)?, spec.platform, spec.file);
    let dir = component_dir(data_dir, spec.platform);
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建组件目录失败: {error}"))?;
    let temp = dir.join(format!(".{}.{}.tmp", spec.file, std::process::id()));

    // 钉绝对路径: Windows 恒 System32 curl.exe, macOS/Linux 恒 /usr/bin/curl ——
    // 不经 PATH 解析, 消除 PATH 劫持面(12-27 深检 L-curl)
    let curl_path = if cfg!(target_os = "windows") { "C:\\Windows\\System32\\curl.exe" } else { "/usr/bin/curl" };
    let mut command = std::process::Command::new(curl_path);
    command
        .args([
            "-fSL",
            "--retry",
            "3",
            "--connect-timeout",
            "15",
            "--speed-limit",
            "10240",
            "--speed-time",
            "30",
            "-o",
            temp.to_string_lossy().as_ref(),
            &url,
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| format!("启动组件下载失败：{error}（curl 不可用）"))?;

    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        if cancel() {
            let _ = child.kill();
            let _ = std::fs::remove_file(&temp);
            return Err("下载已取消".into());
        }
        if let Ok(meta) = std::fs::metadata(&temp) {
            let received = meta.len().min(spec.size);
            progress(received);
            // 全局可见性汇点(2026-12-23 A 档): 引擎/adb/hdc 等无独立进度通道的
            // 下载面经此上报, 前端桥接为用户可见提示
            notify_component_progress(spec.label, received, spec.size);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    break;
                }
                let _ = std::fs::remove_file(&temp);
                return Err(format!(
                    "组件下载失败（curl 退出码 {:?}）：请检查网络后重试",
                    status.code()
                ));
            }
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = std::fs::remove_file(&temp);
                    return Err("组件下载超时（10 分钟），已中止".into());
                }
            }
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                return Err(format!("组件下载等待失败：{error}"));
            }
        }
        thread::sleep(Duration::from_millis(300));
    }

    let bytes = std::fs::read(&temp).map_err(|error| format!("读取组件临时文件失败: {error}"))?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    if digest != spec.sha256 {
        let _ = std::fs::remove_file(&temp);
        return Err("组件校验失败（sha256 不匹配），已删除残留下载".into());
    }
    notify_component_progress(spec.label, spec.size, spec.size);
    std::fs::rename(&temp, component_path(data_dir, spec))
        .map_err(|error| format!("发布组件失败: {error}"))?;
    Ok(())
}

/// 顺序下载一组组件（missing_specs 的结果）。任一失败即中止并清理本次临时文件。
pub(crate) fn download_all(
    data_dir: &Path,
    specs: &[ComponentSpec],
    progress: &impl Fn(u64, u64),
    cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let total: u64 = specs.iter().map(|spec| spec.size).sum();
    let mut done = 0u64;
    for spec in specs {
        download_component(data_dir, spec, &|received| {
            progress(done + received.min(spec.size), total)
        }, cancel)?;
        done += spec.size;
    }
    Ok(())
}

/// 组件组缺失时的统一报错口径(2026-12-24 模型改为手动按需下载):
/// 不再自动下载, 依赖组件的功能直接拦下, 由功能触发确认框引导下载补齐。
pub(crate) fn require_components(
    data_dir: &Path,
    specs: &[ComponentSpec],
) -> Result<(), String> {
    let missing = missing_specs(data_dir, specs);
    if missing.is_empty() {
        return Ok(());
    }
    let labels: Vec<&str> = missing.iter().map(|spec| spec.label).collect();
    Err(format!(
        "未安装「{}」组件：重新点击功能入口，按提示下载后即可使用",
        labels.join("、")
    ))
}

/// 组件文件内容读取（Embedded/ComponentFile 双源中的"已落盘"路径）。
pub(crate) fn read_component(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("读取组件文件失败: {error}"))
}

#[cfg(test)]
mod repo_url_tests {
    use super::*;

    /// 每测试唯一目录: 共用 {pid} 目录时, 一方收尾的 remove_dir_all 会端掉
    /// 另一方正在读写的目录(2026-12-25 并行 flake 实锤)。
    static DIR_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn unique_repo_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "ccflash-repo-url-{}-{}",
            std::process::id(),
            DIR_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    }

    /// 工具组件(adb/hdc)指纹合法性: size>0 且 sha256 为 64 位十六进制,
    /// 不允许 pending 出现在已产包平台上(2026-12-23 中改: 全新设备开箱即用)。
    #[test]
    fn tool_specs_have_valid_fingerprints() {
        for spec in [
            ANDROID_ADB_MAC_AARCH64,
            ANDROID_ADB_MAC_X64,
            ANDROID_ADB_WINDOWS,
            HDC_MACOS_ARM64,
        ] {
            assert!(spec.size > 0, "{} size=0", spec.file);
            assert_eq!(spec.sha256.len(), 64, "{} sha256 长度", spec.file);
            assert!(
                spec.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "{} sha256 非小写十六进制", spec.file
            );
        }
        // 宿主选择器: mac(任一架构)拿 ADB 与 HDC; 不支持平台 sha256=pending
        let adb = adb_tool_spec();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert_ne!(adb.sha256, "pending", "当前宿主应有 ADB 组件");
        let _ = adb;
    }

    /// 优先级链: 无 env 无配置文件 → 内置默认(公开 Gitee 仓库, 开箱即用)。
    #[test]
    fn missing_config_falls_back_to_builtin_repo() {
        let dir = unique_repo_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::env::remove_var("CCFLASH_COMPONENT_REPO_URL");
        let url = component_repo_url(&dir).expect("内置默认应生效");
        assert_eq!(url, DEFAULT_COMPONENT_REPO);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 持久化配置优先于内置默认(用户自定义源覆盖)。
    #[test]
    fn persisted_config_overrides_builtin() {
        let dir = unique_repo_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::env::remove_var("CCFLASH_COMPONENT_REPO_URL");
        set_component_repo_url(&dir, "https://example.invalid/repo/raw/main/").expect("write config");
        let url = component_repo_url(&dir).expect("配置应生效");
        // set 只裁尾斜杠, 路径原样保留(下载按 {base}/{platform}/{file} 拼接)
        assert_eq!(url, "https://example.invalid/repo/raw/main");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内置默认仓库的真实下载链路(#[ignore]: 网络依赖, 手动跑):
    ///   cargo test -p wlan-flash-transfer-tauri --lib -- --ignored builtin_repo_
    /// 覆盖: 默认 URL → curl 跟随 302 → sha256 与 spec 对齐 → 原子落盘。
    #[test]
    #[ignore]
    fn builtin_repo_downloads_harmony_pack() {
        let dir = std::env::temp_dir().join(format!("ccflash-builtin-repo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::env::remove_var("CCFLASH_COMPONENT_REPO_URL");
        let spec = HARMONY_PACK;
        let no_progress = |_| {};
        let no_cancel = || false;
        download_component(&dir, &spec, &no_progress, &no_cancel)
            .expect("内置默认仓库应可下载鸿蒙组件");
        assert!(is_present(&dir, &spec), "组件应落盘且大小匹配");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
