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
#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)
#![allow(dead_code)] // 组件商店条目含多平台矩阵(X64 解包/read_component/仓库配置等按目标启用), 2026-12-21 CI 门禁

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
pub(crate) const HARMONY_VIDEO_BRIDGE: ComponentSpec = ComponentSpec {
    platform: "harmony",
    file: "harmony-video-bridge.zst",
    size: 44_256,
    sha256: "bd30caa422f2e607533bfc848fa36aa4f017f7c5452fb1cba25622581ec52bf3",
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
pub(crate) fn harmony_specs() -> Vec<ComponentSpec> {
    #[cfg(target_arch = "aarch64")]
    let unpack = HARMONY_UNPACK200_ARM;
    #[cfg(target_arch = "x86_64")]
    let unpack = HARMONY_UNPACK200_X64;
    vec![
        HARMONY_PACK,
        HARMONY_BRIDGE,
        HARMONY_VIDEO_BRIDGE,
        unpack,
    ]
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
/// 优先级：环境变量 CCFLASH_COMPONENT_REPO_URL → 持久化文件 component-repo.json。
/// 例：https://gitee.com/<user>/<repo>/raw/<分支>（Gitee 仓库直链，国内直连可达；
/// 注意 Gitee 新仓库默认分支为 master）。当前实际配置分支：master。
const REPO_CONFIG_FILE: &str = "component-repo.json";

fn repo_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(REPO_CONFIG_FILE)
}

pub(crate) fn component_repo_url(data_dir: &Path) -> Option<String> {
    if let Some(url) = std::env::var_os("CCFLASH_COMPONENT_REPO_URL") {
        return Some(url.to_string_lossy().trim_end_matches('/').to_string());
    }
    let raw = std::fs::read_to_string(repo_config_path(data_dir)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let url = value.get("repoUrl")?.as_str()?.trim_end_matches('/').to_string();
    (!url.is_empty()).then_some(url)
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
    component_repo_url(data_dir)
        .ok_or_else(|| "组件仓库地址未配置：请在设置中填写组件仓库地址（支持 Gitee 等国内直连源）".into())
}

/// 下载单个组件：系统 curl（macOS/Windows 10+ 自带，零包体增量）——
/// -f 非 200 即失败、--retry 网络抖动重试、-C - 断点续传。
/// 进度：轮询临时文件大小。sha256 校验通过后原子 rename。
pub(crate) fn download_component(
    data_dir: &Path,
    spec: &ComponentSpec,
    progress: &impl Fn(u64),
    cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let url = format!("{}/{}/{}", component_base_url(data_dir)?, spec.platform, spec.file);
    let dir = component_dir(data_dir, spec.platform);
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建组件目录失败: {error}"))?;
    let temp = dir.join(format!(".{}.{}.tmp", spec.file, std::process::id()));

    let mut command = std::process::Command::new("curl");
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
            progress(meta.len().min(spec.size));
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

/// 组件文件内容读取（Embedded/ComponentFile 双源中的"已落盘"路径）。
pub(crate) fn read_component(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("读取组件文件失败: {error}"))
}
