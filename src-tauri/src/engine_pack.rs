//! 桌面共享能力包(ccflash-engine)的落盘管理与调用。
//!
//! 能力包懒加载(路径 2): 重能力物理拆入 engine/ crate, 主包不含采集/编码/WebRTC/
//! 输入注入; 用户首次使用投屏/远控时经 component_store 下载引擎二进制(平台专属
//! zst 包, sha256 校验 + 原子落盘), 之后永久离线可用。
//!
//! 布局: <data_dir>/phone-mirror/components/desktop-engine/
//!   - engine-<版本>-<平台>-<sha 前 16 位>.zst  下载原包(内容寻址, 见 engine_file_name)
//!   - installed-<版本>-<sha 前 16 位>          安装完成标记(存在即视为已就绪; 指纹变化 = 新包 = 自动重下)
//!   - ccflash-engine                            解压后的引擎二进制(固定名, 覆盖旧版)
//!
//! dev 覆盖: CCFLASH_ENGINE_PATH 指向本地构建的引擎二进制时跳过下载(调试引擎改动用)。
//!
//! 顶层模块(不挂 share/desktop): 桌面共享与手机投屏两条链路都经它获取引擎,
//! 只依赖桌面目标与 phone-mirror 的组件下载栈(zstd 解压段单独门控)。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::phone_mirror::component_store::ComponentSpec;

/// 主程序 data_dir 全局上下文: tauri 命令层启动早期注入一次, spawn 链路(supervisor →
/// worker)内部读取 —— 避免 create 签名穿透改动(与 supervisor 单例同模式)。
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn set_data_dir(dir: PathBuf) {
    let _ = DATA_DIR.set(dir);
}

pub(crate) fn resolved_data_dir() -> Result<&'static Path, String> {
    if let Some(p) = DATA_DIR.get() {
        return Ok(p.as_path());
    }
    // HTTP 触达路径(v6 连接码直控的自动批准 → 会话创建 → 引擎拉起)可能早于任何
    // tauri 命令注入(2026-12-22 双实例复现实锤: 目标端 fresh 启动后首个连接码请求
    // 即死在 DATA_DIR 未初始化, viewer 被吞成"未开启连接码直接控制")。
    // 回退 = ui_pref_dir(): 与发布版 app_data_dir 同目录(cfg! debug 分叉仅影响
    // debug 构建的调试目录, 发布版两者一致), 推导一次后缓存, 语义与注入等价。
    let dir = crate::server::chat::ui_pref_dir()
        .ok_or_else(|| "共享能力包目录未初始化(服务未就绪): 无法定位应用数据目录".to_string())?;
    let _ = DATA_DIR.set(dir);
    DATA_DIR
        .get()
        .map(|p| p.as_path())
        .ok_or_else(|| "共享能力包目录未初始化(服务未就绪)".to_string())
}

/// 组件平台目录名(component_store 布局)。
const ENGINE_PLATFORM: &str = "desktop-engine";
/// 解压后的引擎二进制固定文件名。
#[cfg(target_os = "windows")]
const ENGINE_BINARY: &str = "ccflash-engine.exe";
#[cfg(not(target_os = "windows"))]
const ENGINE_BINARY: &str = "ccflash-engine";

// --- 平台目标标识与包指纹(scripts/engine-pack.sh 产出后回填; 资源变更必须同步) ---
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
const ENGINE_TARGET: &str = "darwin-aarch64";
#[cfg(all(target_arch = "x86_64", target_os = "macos"))]
const ENGINE_TARGET: &str = "darwin-x86_64";
#[cfg(all(target_arch = "x86_64", target_os = "windows"))]
const ENGINE_TARGET: &str = "windows-x86_64";
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
const ENGINE_TARGET: &str = "linux-x86_64";
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
const ENGINE_TARGET: &str = "linux-aarch64";
// 尚无产出的平台: 常量留 pending 值, 下载前即拒绝(防呆, 不允许错误安装)。
#[cfg(not(any(
    all(target_arch = "aarch64", target_os = "macos"),
    all(target_arch = "x86_64", target_os = "macos"),
    all(target_arch = "x86_64", target_os = "windows"),
    all(target_arch = "x86_64", target_os = "linux"),
    all(target_arch = "aarch64", target_os = "linux")
)))]
const ENGINE_TARGET: &str = "unknown";

/// 引擎包组件描述(下载安装与诊断状态同源)。file 名带版本与内容指纹(编译期钉死),
/// 升版本或引擎包指纹变化都换文件名 = 自动重下。
pub(crate) fn engine_spec() -> ComponentSpec {
    ComponentSpec {
        platform: ENGINE_PLATFORM,
        file: engine_file_name(),
        size: engine_pack_size(),
        sha256: engine_pack_sha256(),
        label: "共享能力包(投屏/远控引擎)",
    }
}

/// 包文件名/安装标记里的内容指纹段长度(sha256 前 16 位; 与 engine-pack.yml 打包命名一致)。
const PACK_DIGEST_LEN: usize = 16;

/// 内容指纹段: 已回填平台取 sha256 前 16 位, 未回填平台原样为 pending(下载侧哨兵)。
fn pack_digest() -> &'static str {
    let sha = engine_pack_sha256();
    &sha[..sha.len().min(PACK_DIGEST_LEN)]
}

/// 引擎包文件名: engine-<版本>-<平台>-<指纹>.zst —— 内容寻址(2026-12-30)。
/// 此前固定为 engine-<版本>-<平台>.zst: 同一 1.3.3.x 系列内 engine/protocol 变更触发
/// engine-pack.yml 重打包时, 重建哈希漂移(12-28 实锤 1852642→1852599)会覆盖 Gitee 同名
/// 文件, 已发布版本钉住的旧 sha 立即校验失败。改为指纹入名后组件仓库只追加不覆盖,
/// 老版本下载的旧包永远在位; 新版本按新指纹自动重下。拼接需运行时 format, 结果泄漏为
/// &'static 供 ComponentSpec.file 使用。
fn engine_file_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        format!(
            "engine-{}-{}-{}.zst",
            env!("CARGO_PKG_VERSION"),
            ENGINE_TARGET,
            pack_digest()
        )
    })
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn engine_pack_size() -> u64 {
    1741779 // engine 包(engine-pack 工作流自动回填 2026-12-27)
}
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn engine_pack_sha256() -> &'static str {
    "8f4c561b374b324a3d663b6ee81caca084cdb70956bff34a79885c4b9b878fb6"
}
#[cfg(all(target_arch = "x86_64", target_os = "macos"))]
fn engine_pack_size() -> u64 {
    1766539 // engine 包(engine-pack 工作流自动回填 2026-12-27)
}
#[cfg(all(target_arch = "x86_64", target_os = "macos"))]
fn engine_pack_sha256() -> &'static str {
    "57a12fce0bb02d2a479e3a644db5a5c6512a7f673dc6c3ca120ac07c73113f78"
}
// windows 块由 engine-pack.yml 工作流自动回填(构建产出 → scripts/engine-pack-backfill.py
// 校验并落盘 → 提交本文件); pending/0 时下载侧防呆拒绝, 不允许错误安装。
#[cfg(all(target_arch = "x86_64", target_os = "windows"))]
fn engine_pack_size() -> u64 {
    1852601 // engine 包(engine-pack 工作流自动回填 2026-12-30)
}
#[cfg(all(target_arch = "x86_64", target_os = "windows"))]
fn engine_pack_sha256() -> &'static str {
    "35266b02821c813dd0dea4b0e17c0f433b62019882841c3c691e7c3fe5b19efe"
}
#[cfg(not(any(
    all(target_arch = "aarch64", target_os = "macos"),
    all(target_arch = "x86_64", target_os = "macos"),
    all(target_arch = "x86_64", target_os = "windows")
)))]
fn engine_pack_size() -> u64 {
    0
}
#[cfg(not(any(
    all(target_arch = "aarch64", target_os = "macos"),
    all(target_arch = "x86_64", target_os = "macos"),
    all(target_arch = "x86_64", target_os = "windows")
)))]
fn engine_pack_sha256() -> &'static str {
    "pending" // linux 等平台暂不发布引擎包; 接入时由 engine-pack.yml 自动回填
}

pub(crate) fn engine_dir(data_dir: &Path) -> PathBuf {
    crate::phone_mirror::component_store::component_dir(data_dir, ENGINE_PLATFORM)
}

fn engine_binary_path(data_dir: &Path) -> PathBuf {
    engine_dir(data_dir).join(ENGINE_BINARY)
}

fn installed_marker_path(data_dir: &Path) -> PathBuf {
    // 标记名带内容指纹: 同版本内引擎包指纹变化(新包)时旧标记自然失配 → 自动重下。
    // 旧版标记 installed-<版本>(无指纹)在新版里视为未安装, 升级后首用重下一次(约 2MB)。
    engine_dir(data_dir).join(format!(
        "installed-{}-{}",
        env!("CARGO_PKG_VERSION"),
        pack_digest()
    ))
}

/// dev 覆盖: CCFLASH_ENGINE_PATH 指向的本地引擎二进制。
fn engine_override() -> Option<PathBuf> {
    std::env::var_os("CCFLASH_ENGINE_PATH")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

/// 引擎是否可用(dev 覆盖优先, 其次已安装标记, 或组件仓库的二进制在位)。
/// 组件仓库(phone_mirror 组件门控)与 engine_pack 是同一引擎的两种安装入口:
/// 组件仓库下载自带 sha256 校验, 二进制在位即可用 —— 只认自家标记会把
/// 组件仓库装的引擎误判为未安装(12-30 用户实锤: 下载后仍报未安装)。
/// 引擎包指纹升级的重下语义由组件仓库自身的 manifest 校验承担。
pub(crate) fn engine_available(data_dir: &Path) -> bool {
    engine_override().is_some()
        || installed_marker_path(data_dir).exists()
        || engine_executable(data_dir).is_some()
}

/// 解析可执行引擎路径; 不可用时返回 None。
pub(crate) fn engine_executable(data_dir: &Path) -> Option<PathBuf> {
    engine_override().or_else(|| {
        let path = engine_binary_path(data_dir);
        path.is_file().then_some(path)
    })
}

/// 确保引擎在位并返回可执行路径(spawn 入口用): 全局 data_dir + 校验 + 解析。
/// 手动按需下载模型(2026-12-24): 缺包直接拦下并指引, 不再自动下载。
pub(crate) fn ensure_engine_resolved() -> Result<PathBuf, String> {
    let data_dir = resolved_data_dir()?;
    require_engine(data_dir)?;
    engine_executable(data_dir).ok_or_else(|| "引擎包安装状态异常, 请重试".to_string())
}

/// 宿主接待连接时自愈引擎能力包(2026-12-28 用户截图): 共享 worker 只在被控端(宿主)
/// 拉起, 引擎包必须装在宿主而非发起端。填码直连/可信连接在批准前调用: 已安装直接
/// 返回, 缺失则按需下载安装(进度经 component://progress 汇点)。同步阻塞, 调用方必须
/// 已在 blocking 线程内。
#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
pub(crate) fn ensure_engine_installed() -> Result<PathBuf, String> {
    let data_dir = resolved_data_dir()?;
    ensure_engine_installed_at(data_dir)
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
fn ensure_engine_installed_at(data_dir: &Path) -> Result<PathBuf, String> {
    if !(engine_available(data_dir) && engine_executable(data_dir).is_some()) {
        install_engine(data_dir)?;
    }
    engine_executable(data_dir).ok_or_else(|| "引擎包安装状态异常, 请重试".to_string())
}

/// 引擎能力包校验: 已安装则放行; 缺失/pending 直接报错并指引功能触发下载。
pub(crate) fn require_engine(data_dir: &Path) -> Result<(), String> {
    if engine_available(data_dir) && engine_executable(data_dir).is_some() {
        return Ok(());
    }
    if engine_spec().sha256.starts_with("pending") {
        return Err(format!(
            "共享能力包尚未支持当前平台({ENGINE_TARGET}): 请等待后续版本发布"
        ));
    }
    Err("未安装「共享能力包」组件：点击功能入口（查看画面/共享桌面），按提示下载后即可使用".into())
}

/// 从组件仓库安装引擎能力包(仅组件下载命令调用): 下载 + sha256 校验 + 解压 +
/// chmod + 写安装标记。下载约 2-3MiB, 同步阻塞 —— 调用方必须在 blocking 线程里跑。
pub(crate) fn install_engine(data_dir: &Path) -> Result<(), String> {
    // 安装互斥(深检 P2-10): 桌面共享(share/worker.rs, 不持 manager operation 锁)与
    // 手机投屏(manager 持锁)可能并发首次触发下载 —— 临时文件按进程 PID 命名, 同进程
    // 并发写同一文件互踩必致 sha256 校验失败。同进程内以静态锁串行化整段安装。
    static INSTALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _install_guard = INSTALL_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // 就绪判定 = 安装标记与引擎二进制同时在场(深检 P2-3): 标记在而二进制被清理工具
    // 删除时继续走下方重装, 避免提前返回造成"安装状态异常, 请重试"无自愈死循环。
    if engine_available(data_dir) && engine_executable(data_dir).is_some() {
        return Ok(());
    }
    if engine_spec().sha256.starts_with("pending") {
        return Err(format!(
            "共享能力包尚未支持当前平台({ENGINE_TARGET}): 请等待后续版本发布"
        ));
    }
    #[cfg(not(feature = "phone-mirror"))]
    {
        let _ = data_dir;
        Err("当前构建不含组件下载栈, 无法获取共享能力包".into())
    }
    #[cfg(feature = "phone-mirror")]
    {
        let spec = engine_spec();
        let no_progress = |_| {};
        let no_cancel = || false;
        crate::phone_mirror::component_store::download_component(
            data_dir,
            &spec,
            &no_progress,
            &no_cancel,
        )?;

        // zst → 引擎二进制: 流式解压 + 原子落盘
        let pack_path =
            crate::phone_mirror::component_store::component_path(data_dir, &spec);
        let binary = engine_binary_path(data_dir);
        let temp_binary =
            engine_dir(data_dir).join(format!(".{ENGINE_BINARY}.{}.tmp", std::process::id()));
        decompress_to(&pack_path, &temp_binary)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temp_binary, std::fs::Permissions::from_mode(0o755))
                .map_err(|error| format!("设置引擎执行权限失败: {error}"))?;
        }
        std::fs::rename(&temp_binary, &binary)
            .map_err(|error| format!("发布引擎二进制失败: {error}"))?;
        let _ = std::fs::remove_file(&pack_path); // 原包用后即弃(省磁盘)

        if std::fs::write(installed_marker_path(data_dir), env!("CARGO_PKG_VERSION")).is_err() {
            // 标记写失败(磁盘满/权限)会让"二进制在而标记不在"的半安装态卡死 require:
            // 回滚二进制回到干净未安装态, 下次重装自愈(2026-12-25 深检 P3-6)
            let _ = std::fs::remove_file(&binary);
            return Err("写入引擎安装标记失败，已回滚；请检查磁盘空间后重试".into());
        }
        Ok(())
    }
}

/// zstd 流式解压(与投屏组件同一依赖栈); 输出写临时路径, 由调用方原子 rename。
#[cfg(feature = "phone-mirror")]
fn decompress_to(pack: &Path, out: &Path) -> Result<(), String> {
    use std::io::Write;
    let input = std::fs::File::open(pack).map_err(|error| format!("打开引擎包失败: {error}"))?;
    let mut decoder = zstd::stream::Decoder::new(std::io::BufReader::new(input))
        .map_err(|error| format!("初始化 zstd 解码失败: {error}"))?;
    let output =
        std::fs::File::create(out).map_err(|error| format!("创建引擎临时文件失败: {error}"))?;
    let mut writer = std::io::BufWriter::new(output);
    std::io::copy(&mut decoder, &mut writer).map_err(|error| format!("解压引擎包失败: {error}"))?;
    writer
        .flush()
        .map_err(|error| format!("落盘引擎失败: {error}"))?;
    Ok(())
}

/// 引擎 `--list-sources` 一次性子命令: stdout JSON(显示器+窗口枚举)。
/// 引擎不可用时返回 None(调用方降级为静态主屏幕项); 引擎僵死时 5s 超时收割,
/// 避免调用线程随子进程永久挂起(深检 P2-4)。
pub(crate) fn list_sources(data_dir: &Path) -> Option<serde_json::Value> {
    use std::io::Read;
    use std::time::{Duration, Instant};
    let engine = engine_executable(data_dir)?;
    let mut child = std::process::Command::new(engine)
        .arg("--list-sources")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    };
    if !status.success() {
        return None;
    }
    let mut stdout = String::new();
    child.stdout.take()?.read_to_string(&mut stdout).ok()?;
    serde_json::from_str(stdout.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_paths_are_versioned_and_stable() {
        let dir = Path::new("/tmp/ccflash-engine-test");
        assert!(engine_dir(dir).ends_with(ENGINE_PLATFORM));
        assert!(installed_marker_path(dir)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn spec_file_carries_version_target_and_content_digest() {
        let spec = engine_spec();
        assert_eq!(spec.platform, ENGINE_PLATFORM);
        // 内容寻址命名(2026-12-30): 指纹入名, 组件仓库只追加不覆盖
        assert_eq!(
            spec.file,
            format!(
                "engine-{}-{}-{}.zst",
                env!("CARGO_PKG_VERSION"),
                ENGINE_TARGET,
                &spec.sha256[..spec.sha256.len().min(PACK_DIGEST_LEN)]
            )
        );
        let marker = installed_marker_path(Path::new("/tmp/ccflash-engine-test"))
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            marker,
            format!(
                "installed-{}-{}",
                env!("CARGO_PKG_VERSION"),
                &spec.sha256[..spec.sha256.len().min(PACK_DIGEST_LEN)]
            )
        );
    }

    #[test]
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    fn ensure_engine_installed_reuses_existing_engine_without_download() {
        let dir = std::env::temp_dir().join(format!(
            "ccflash-engine-ready-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let engine_dir = engine_dir(&dir);
        std::fs::create_dir_all(&engine_dir).unwrap();
        let binary = engine_dir.join(ENGINE_BINARY);
        std::fs::write(&binary, b"fake-engine").unwrap();
        std::fs::write(installed_marker_path(&dir), env!("CARGO_PKG_VERSION")).unwrap();

        let resolved = ensure_engine_installed_at(&dir).expect("已安装引擎应直接复用");
        assert_eq!(resolved, binary);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
