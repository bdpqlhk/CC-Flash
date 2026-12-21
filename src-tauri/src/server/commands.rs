//! Tauri 命令(桌面窗口经 invoke 调用, 免端口发现/CORS)
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---- Tauri 命令(桌面窗口经 invoke 调用, 免端口发现/CORS) ----

/// 磁盘空间(共享目录所在卷): (可用, 总量)
pub fn disk_space() -> (Option<u64>, Option<u64>) {
    (
        fs2::available_space(share_dir()).ok(),
        fs2::total_space(share_dir()).ok(),
    )
}

/// 访问码持久化文件(与目录/端口偏好同目录; Android 放 app 专属目录)
pub(crate) fn pin_pref_file() -> PathBuf {
    // 单测共享进程: 不读写真实用户的 PIN 文件
    if cfg!(test) {
        return std::env::temp_dir().join(format!(".ccflash-pin-test-{}", std::process::id()));
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if let Some(d) = platform_default_dir() {
        return Path::new(d).join(PIN_PREF_FILE);
    }
    #[cfg(target_os = "windows")]
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:".into());
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join(PIN_PREF_FILE)
}

/// 访问码(可选): Some(pin) 时非回环的 API/WS 请求必须携带 ?pin= 或 X-Access-Pin。
/// 状态持久化(重启回载, 保护不静默消失), HTTP /api/info 不下发码值; 回环(本机/桌面壳)豁免
/// 6 位数字配对码: 必须来自 CSPRNG。时间/pid 可被推算, 而移动端配对码是
/// 同机其他 App 与本机服务之间唯一的隔离手段。
pub(crate) fn new_pin() -> String {
    let mut bytes = [0u8; 4];
    fill_random(&mut bytes);
    let n = u32::from_le_bytes(bytes) % 900_000;
    format!("{:06}", 100_000 + n)
}

/// 访问码“是否开启”的独立标记(与码值分离)。老用户只有码值文件, 读取时按
/// 兼容路径视为已开启; 明确关闭后写 "0", 防止残留码值文件在重启后把保护复活。
pub(crate) fn pin_enabled_file() -> PathBuf {
    pin_pref_file().with_file_name(PIN_ENABLED_PREF_FILE)
}

pub(crate) fn write_pin_enabled(enabled: bool) -> std::io::Result<()> {
    write_secret_atomic(&pin_enabled_file(), if enabled { b"1" } else { b"0" })
}

/// 安装新令牌: 先落码值, 再写 enabled 标记; 两者任一失败都必须让调用方知道。
/// 否则"标记 0 + 码值文件"会在重启时被误判为已关闭, 保护静默消失。
pub(crate) fn install_pin(pin: &str) -> std::io::Result<()> {
    write_secret_atomic(&pin_pref_file(), pin.as_bytes())?;
    if let Err(e) = write_pin_enabled(true) {
        // 标记写失败时不能把码值单独留在磁盘上, 否则重启会出现关闭标记+码值的矛盾状态
        let _ = std::fs::remove_file(pin_pref_file());
        return Err(e);
    }
    Ok(())
}

/// 原子写敏感文件: 临时文件(0600) → rename, 掉电/截断不会留下半截 PIN
pub(crate) fn write_secret_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::AtomicU64;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    // 全新配置目录尚未被任何 pref 创建时, peer-bindings/peer-cache 落盘会失败
    // 且被 `let _ =` 吞掉(B2-22); 其余保存路径都有 create_dir_all
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("secret");
    // 唯一临时名: 固定 `.name.tmp` 在并发写(PIN/聊天/偏好调试)时会互相覆盖。
    let tmp = path.with_file_name(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(e) = write_secret(&tmp, data) {
        // tmp 已建后的失败路径必须清理残留(遍3缓办): 半截 tmp 不会被 rename 消费
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        // Windows 目标已存在时部分环境 rename 不替换。旧实现先删目标再重试,
        // 第二次 rename 仍失败时会把唯一副本删掉(PIN/聊天历史静默丢失)。
        // 改为先把旧文件改名到 .bak, 新文件失败时回滚; 不覆盖唯一副本。
        if cfg!(windows) && path.exists() {
            let bak = path.with_file_name(format!(
                ".{name}.bak-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            if std::fs::rename(path, &bak).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            return match std::fs::rename(&tmp, path) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&bak);
                    Ok(())
                }
                Err(e2) => {
                    // 恢复旧文件; 恢复也失败时保留 .bak 供人工恢复, 绝不删唯一副本。
                    let _ = std::fs::rename(&bak, path);
                    let _ = std::fs::remove_file(&tmp);
                    Err(e2)
                }
            };
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub(crate) fn access_pin() -> &'static Mutex<Option<String>> {
    static PIN: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    PIN.get_or_init(|| {
        // 单测不读写真实用户的 PIN 文件
        if cfg!(test) {
            return Mutex::new(None);
        }
        let path = pin_pref_file();
        let mobile_auto = cfg!(any(target_os = "android", target_os = "ios"));
        // enabled 标记与码值分离: “没有码值文件”不再等同于“从未开启” ——
        // 网络 home 未挂载/文件被临时清理时必须 fail-closed，而不是静默裸跑。
        let (enabled, enabled_read_err) = match std::fs::read_to_string(pin_enabled_file()) {
            Ok(s) => match s.trim() {
                "1" => (Some(true), false),
                "0" => (Some(false), false),
                // 标记存在但内容损坏: 不能当作“从未开启”, 交给 fail-closed 分支
                _ => (None, true),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, false),
            Err(_) => (None, true),
        };
        let mint = |reason: &str| -> Option<String> {
            let pin = new_pin();
            match install_pin(&pin) {
                Ok(()) => push_log_warn(format!("{reason}；已生成新配对码，请在 CC设置 查看")),
                Err(e) => push_log_err(format!(
                    "{reason}；已生成内存令牌但无法落盘（重启会再次轮换）: {e}"
                )),
            }
            Some(pin)
        };
        let saved = match std::fs::read_to_string(&path) {
            Ok(s) => {
                let s = s.trim().to_string();
                if let Some(pin) = (!s.is_empty()).then_some(s) {
                    // 明确关闭后残留的码值文件不能把保护“复活”
                    if enabled == Some(false) {
                        // 明确关闭路径会同时删除码值; 这里仍有码值说明关闭未完成或标记写失败。
                        // fail-closed: 保留保护并告警, 下次显式关闭成功后再撤码。
                        push_log_warn(
                            "访问令牌标记为关闭但码值仍存在，按 fail-closed 保留保护".into(),
                        );
                        Some(pin)
                    } else {
                        Some(pin)
                    }
                } else if enabled == Some(false) {
                    None
                } else if enabled == Some(true) || enabled_read_err || mobile_auto {
                    mint("访问令牌文件为空")
                } else {
                    None
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if enabled == Some(false) {
                    None
                } else if enabled == Some(true) || enabled_read_err || mobile_auto {
                    // 移动端默认强制生成; 桌面端在 enabled 标记存在时也 fail-closed。
                    mint(if mobile_auto {
                        "移动端本机访问令牌缺失"
                    } else {
                        "访问令牌已开启但码值文件缺失"
                    })
                } else {
                    None
                }
            }
            Err(e) => {
                // 明确关闭时即使残留码值读不出来也不能复活保护
                if enabled == Some(false) {
                    let _ = std::fs::remove_file(&path);
                    None
                } else {
                    // 码值读取失败(权限/网络盘异常)时不能静默降级为无保护
                    mint(&format!("访问令牌文件读取失败({e})"))
                }
            }
        };
        Mutex::new(saved)
    })
}
