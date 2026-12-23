//! 主程序与引擎进程共享的线协议(单一事实来源)。
//!
//! 两侧经 #[path] 引用同一份源文件:
//! - 主 crate: src-tauri/src/share/mod.rs (`#[path = "../../../protocol/mod.rs"]`)
//! - 引擎 crate: engine/src/lib.rs (`#[path = "../../protocol/mod.rs"]`)
//!
//! 本目录只允许 serde/std 依赖(不得引用任一侧的运行时/框架)。
//! 协议模型面向全功能形态定义; 各侧按 feature 组合只用其中一部分,
//! 未用项在本侧必然报死代码 —— 结构性死代码, 非坏味道, 统一 allow。
#![allow(dead_code)]

pub(crate) mod model;
pub(crate) mod video_protocol;
pub(crate) mod worker_protocol;

pub fn is_harmony_bridge(path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    name == "harmony-bridge"
        || name.strip_prefix("harmony-bridge-").is_some_and(|hash| {
            hash.len() == 12 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// trust 判定 hook: 控制权限的信任判定只存在于主进程(share::trust 依赖设备身份栈,
/// 引擎进程与无身份构建不含)。主 crate 启动时经 set() 注入真实判定;
/// 未注入时一律拒绝(allowed=false) —— 快照逻辑(model.rs)经本 hook 取值。
pub mod trust_hook {
    use std::sync::OnceLock;

    /// 返回 (是否放行, 拒绝原因)
    pub type TrustProbe = fn() -> (bool, String);

    static PROBE: OnceLock<TrustProbe> = OnceLock::new();

    /// 注入真实 trust 判定(主 crate 启动早期调用一次)。
    pub fn set(probe: TrustProbe) {
        let _ = PROBE.set(probe);
    }

    pub(crate) fn control_trust() -> (bool, String) {
        PROBE
            .get()
            .map(|probe| probe())
            .unwrap_or((false, "trust 层未加载".to_string()))
    }
}
