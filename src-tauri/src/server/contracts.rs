//! 服务控制与前端配置的类型化契约。
//!
//! HTTP `/api/info`、`/api/control/status` 和桌面 IPC 共用这些结构, 字段命名由
//! serde 统一转换为前端 camelCase; 新增字段属于向后兼容扩展, 已有字段不改名。
//! 所有响应先经过这里再序列化, 避免 `serde_json::json!` 手写键名造成前后端漂移。

use super::*;
use serde::Serialize;

/// 服务生命周期的可观测阶段。`stopping` 优先于 `running`, 让前端能够区分
/// "已停止"与"正在优雅停服"。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServicePhase {
    Stopped,
    Running,
    Stopping,
}

impl ServicePhase {
    pub(crate) fn detect(running: bool, stopping: bool) -> Self {
        if stopping {
            Self::Stopping
        } else if running {
            Self::Running
        } else {
            Self::Stopped
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSnapshot {
    pub running: bool,
    pub port: u16,
    pub ip: String,
    pub phase: ServicePhase,
}

impl ServiceSnapshot {
    pub(crate) fn from_state(running: bool, port: u16, ip: String, stopping: bool) -> Self {
        Self {
            running,
            port,
            ip,
            phase: ServicePhase::detect(running, stopping),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontendConfig {
    pub nick_max: usize,
    pub msg_max: usize,
    pub default_nick: String,
    pub chat_max: usize,
    pub poll: PollIntervals,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollIntervals {
    pub chat: u64,
    pub files: u64,
    pub status: u64,
    pub logs: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InfoResponse {
    pub ip: String,
    pub port: u16,
    pub running: bool,
    pub phase: ServicePhase,
    pub version: String,
    pub config: FrontendConfig,
    pub pin_enabled: bool,
    pub open_lan: bool,
    pub lan_active: bool,
    pub ui_theme: Option<String>,
    pub ui_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlStatusResponse {
    pub running: bool,
    pub port: u16,
    pub ip: String,
    pub phase: ServicePhase,
    pub share: Option<String>,
    pub free: String,
    pub total: String,
    pub version: String,
    pub config: FrontendConfig,
    pub pin_enabled: bool,
    pub open_lan: bool,
    pub lan_active: bool,
    pub pin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ControlStatusResponse {
    pub(crate) fn unavailable(error: impl Into<String>) -> Self {
        Self {
            running: false,
            port: 0,
            ip: "--".into(),
            phase: ServicePhase::Stopped,
            share: None,
            free: "无法获取".into(),
            total: "无法获取".into(),
            version: APP_VERSION.into(),
            config: frontend_config(),
            pin_enabled: false,
            open_lan: false,
            lan_active: false,
            pin: String::new(),
            error: Some(error.into()),
        }
    }
}

/// 语音识别配置探测: 前端据此选择讯飞代理 / 回落 Web Speech。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub configured: bool,
}

/// 桌面控制命令的统一返回结构。成功时省略 error, 停止命令没有 port。
#[derive(Debug, Clone, Serialize)]
pub struct CommandResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl CommandResult {
    pub(crate) fn success(port: Option<u16>) -> Self {
        Self {
            ok: true,
            port,
            error: None,
        }
    }

    pub(crate) fn failure(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            port: None,
            error: Some(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_phase_prefers_stopping() {
        assert_eq!(ServicePhase::detect(false, false), ServicePhase::Stopped);
        assert_eq!(ServicePhase::detect(true, false), ServicePhase::Running);
        assert_eq!(ServicePhase::detect(true, true), ServicePhase::Stopping);
        assert_eq!(ServicePhase::detect(false, true), ServicePhase::Stopping);
    }

    #[test]
    fn control_status_keeps_legacy_fields_and_adds_phase() {
        let value =
            serde_json::to_value(ControlStatusResponse::unavailable("状态读取失败")).unwrap();
        assert_eq!(value["running"], false);
        assert_eq!(value["port"], 0);
        assert_eq!(value["ip"], "--");
        assert_eq!(value["phase"], "stopped");
        assert_eq!(value["pinEnabled"], false);
        assert_eq!(value["lanActive"], false);
        assert_eq!(value["error"], "状态读取失败");
        assert_eq!(value["config"]["poll"]["status"], POLL_STATUS_MS);
    }

    #[test]
    fn info_response_exposes_the_documented_camel_case_contract() {
        let response = InfoResponse {
            ip: "192.168.1.2".into(),
            port: 1688,
            running: true,
            phase: ServicePhase::Running,
            version: APP_VERSION.into(),
            config: frontend_config(),
            pin_enabled: true,
            open_lan: true,
            lan_active: true,
            ui_theme: Some("signal".into()),
            ui_mode: Some("dark".into()),
        };
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["running"], true);
        assert_eq!(value["phase"], "running");
        assert_eq!(value["pinEnabled"], true);
        assert_eq!(value["lanActive"], true);
        assert_eq!(value["uiTheme"], "signal");
        assert_eq!(value["config"]["nickMax"], NICK_MAX_CHARS);
    }

    #[test]
    fn command_result_preserves_the_legacy_stop_failure_shape() {
        let value = serde_json::to_value(CommandResult {
            ok: false,
            port: None,
            error: None,
        })
        .unwrap();
        assert_eq!(value, serde_json::json!({ "ok": false }));
    }

    #[test]
    fn command_result_omits_empty_optional_fields() {
        let started = serde_json::to_value(CommandResult::success(Some(1688))).unwrap();
        assert_eq!(started, serde_json::json!({ "ok": true, "port": 1688 }));
        let stopped = serde_json::to_value(CommandResult::success(None)).unwrap();
        assert_eq!(stopped, serde_json::json!({ "ok": true }));
        let failed = serde_json::to_value(CommandResult::failure("启动失败")).unwrap();
        assert_eq!(
            failed,
            serde_json::json!({ "ok": false, "error": "启动失败" })
        );
    }
}
