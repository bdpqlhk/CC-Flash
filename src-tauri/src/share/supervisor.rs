use super::audit::AuditRing;
use super::model::{
    unix_ms, ControlLease, MediaQuality, PermissionMode, PublicSnapshot, Session, SessionPolicy,
    ShareSource, ShareState, TrustedConnectOrigin, ViewerSession, CONTROL_LEASE_TTL, RESUME_TTL,
    RESUME_TTL_TRUSTED,
    SHARE_PROTOCOL_VERSION, TICKET_TTL, WORKER_HEARTBEAT_TIMEOUT,
};
use super::token::{
    constant_time_eq, digest_text, random_token, request_id, session_id, viewer_id,
};
use serde::Serialize;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

const CONTROL_REQUEST_TTL: std::time::Duration = std::time::Duration::from_secs(60);
const MEDIA_RECONNECT_TTL: std::time::Duration = std::time::Duration::from_secs(60);
const QUALITY_BAD_SAMPLE_LIMIT: u8 = 3;
const QUALITY_GOOD_SAMPLE_LIMIT: u8 = 8;
const ENCODER_BUDGET_US: u64 = 28_000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareError {
    pub(crate) code: String,
    pub(crate) message: String,
    /// 可选机器可读原因(如 session-ended 携带宿主 ended_reason), 观看端据此给出
    /// 可操作文案(宿主结束 / 恢复窗口超时 / 媒体恢复超时 / 引擎异常 / 服务重启)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
}

impl ShareError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            reason: None,
        }
    }

    fn with_reason(mut self, reason: Option<String>) -> Self {
        self.reason = reason.filter(|reason| !reason.is_empty());
        self
    }
}

#[derive(Debug)]
pub(crate) struct CreatedShare {
    pub(crate) snapshot: PublicSnapshot,
    pub(crate) ticket: String,
}

#[derive(Debug)]
pub(crate) struct ClaimedShare {
    pub(crate) snapshot: PublicSnapshot,
    pub(crate) resume_token: String,
}

#[derive(Debug)]
pub(crate) struct ViewerAuth {
    pub(crate) viewer_id: String,
    /// 本次 WS 连接的代际(见 ViewerSession.connection_seq): 断开回报时携带,
    /// supervisor 只在代际仍匹配时才撤销租约。
    pub(crate) connection_seq: u64,
    pub(crate) snapshot: PublicSnapshot,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ShareAppearance {
    pub(crate) ui_theme: Option<String>,
    pub(crate) ui_mode: Option<String>,
}

pub(crate) enum ApproveDecision {
    AllowView,
    AllowControl,
    Deny,
}

pub(crate) enum ControlAction {
    Pause,
    Resume,
    Revoke,
    End,
}

struct Inner {
    session: Option<Session>,
    audit: AuditRing,
    events: broadcast::Sender<PublicSnapshot>,
    realtime: broadcast::Sender<String>,
    last_webrtc_offer: Option<(String, String)>,
}

pub(crate) struct ShareSupervisor {
    inner: Mutex<Inner>,
}

impl ShareSupervisor {
    #[allow(dead_code)]
    pub(crate) fn new() -> Self {
        Self::from_audit(AuditRing::memory())
    }

    fn persistent() -> Self {
        Self::from_audit(AuditRing::persistent(default_audit_path()))
    }

    fn from_audit(audit: AuditRing) -> Self {
        let (events, _) = broadcast::channel(64);
        let (realtime, _) = broadcast::channel(16);
        Self {
            inner: Mutex::new(Inner {
                session: None,
                audit,
                events,
                realtime,
                last_webrtc_offer: None,
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn create(
        &self,
        source: ShareSource,
        permission: PermissionMode,
        source_label: Option<String>,
    ) -> Result<CreatedShare, ShareError> {
        self.create_session(
            crate::server::ShareAdmission::for_test(),
            source,
            permission,
            source_label,
            None,
            None,
            SessionPolicy::default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn create_with_target(
        &self,
        source: ShareSource,
        permission: PermissionMode,
        source_label: Option<String>,
        source_target: Option<String>,
        quality: MediaQuality,
    ) -> Result<CreatedShare, ShareError> {
        self.create_with_target_and_theme(
            crate::server::ShareAdmission::for_test(),
            source,
            permission,
            source_label,
            source_target,
            quality,
            ShareAppearance::default(),
        )
    }

    #[allow(clippy::too_many_arguments)] // 8 参数均为领域必需字段, 结构体封装反而增加间接层
    pub(crate) fn create_with_target_and_theme(
        &self,
        admission: crate::server::ShareAdmission,
        source: ShareSource,
        permission: PermissionMode,
        source_label: Option<String>,
        source_target: Option<String>,
        quality: MediaQuality,
        appearance: ShareAppearance,
    ) -> Result<CreatedShare, ShareError> {
        let auto_grant_control = permission == PermissionMode::ControlRequestable;
        self.create_session(
            admission,
            source,
            permission,
            source_label,
            source_target,
            None,
            SessionPolicy {
                auto_approve_view: false,
                auto_grant_control,
                quality,
                ui_theme: appearance.ui_theme,
                ui_mode: appearance.ui_mode,
                connect_origin: None,
            },
        )
    }

    #[cfg_attr(not(any(feature = "share-device-id", test)), allow(dead_code))]
    #[allow(clippy::too_many_arguments)] // 8 参数均为领域必需字段, 与 create_with_target_and_theme 同口径
    pub(crate) fn create_trusted_with_target(
        &self,
        admission: crate::server::ShareAdmission,
        source: ShareSource,
        permission: PermissionMode,
        source_label: Option<String>,
        source_target: Option<String>,
        quality: MediaQuality,
        connect_origin: TrustedConnectOrigin,
        trusted_device_id: Option<String>,
    ) -> Result<CreatedShare, ShareError> {
        let auto_grant_control = permission == PermissionMode::ControlRequestable;
        let appearance = ShareAppearance {
            ui_theme: crate::server::chat::read_ui_pref("ui-theme"),
            ui_mode: crate::server::chat::read_ui_pref("ui-mode"),
        };
        self.create_session(
            admission,
            source,
            permission,
            source_label,
            source_target,
            trusted_device_id,
            SessionPolicy {
                auto_approve_view: true,
                auto_grant_control,
                quality,
                ui_theme: appearance.ui_theme,
                ui_mode: appearance.ui_mode,
                connect_origin: Some(connect_origin),
            },
        )
    }

    // trusted_device_id 使参数达 8 个: 会话八要素各有明确语义, 拆结构体收益低于直观性。
    #[allow(clippy::too_many_arguments)]
    fn create_session(
        &self,
        admission: crate::server::ShareAdmission,
        source: ShareSource,
        permission: PermissionMode,
        source_label: Option<String>,
        source_target: Option<String>,
        trusted_device_id: Option<String>,
        policy: SessionPolicy,
    ) -> Result<CreatedShare, ShareError> {
        let now = Instant::now();
        let ticket = random_token(32);
        let ticket_digest = digest_text(&["ticket:", &ticket]);
        let mut inner = self.lock();
        if !admission.is_current() {
            return Err(ShareError::new("service-stopped", "本机服务已停止或重启"));
        }
        Self::tick_locked(&mut inner, now);
        if inner
            .session
            .as_ref()
            .is_some_and(|session| !session.state.is_terminal())
        {
            return Err(ShareError::new(
                "session-active",
                "已有共享会话正在运行，请先结束当前会话",
            ));
        }
        let label = clean_label(source_label.as_deref().unwrap_or(match source {
            ShareSource::Screen => "整块屏幕",
            ShareSource::Window => "应用窗口",
        }));
        let target = source_target
            .as_deref()
            .map(|value| clean_visible(value, 96, ""))
            .filter(|value| !value.is_empty());
        let quality = policy.quality;
        let session = Session::new(
            session_id(),
            source,
            label,
            target,
            permission,
            ticket_digest,
            policy,
            trusted_device_id.clone(),
        );
        let session_id = session.id.clone();
        let source_label = session.source_label.clone();
        let source_target = session.source_target.clone();
        let snapshot = session.snapshot(now);
        inner.audit.record(
            &session.id,
            "create",
            "ok",
            format!(
                "source={} permission={}",
                source_name(source),
                permission_name(permission)
            ),
        );
        inner.session = Some(session);
        inner.last_webrtc_offer = None;
        Self::broadcast_locked(&inner, snapshot.clone());
        drop(inner);
        let worker = super::worker::start_for_session(
            admission,
            &session_id,
            source,
            &source_label,
            source_target.as_deref(),
            quality,
        );
        if !admission.is_current() {
            self.worker_fault(&session_id, "service-stopped-during-start");
            return Err(ShareError::new("service-stopped", "本机服务已停止或重启"));
        }
        match worker {
            Ok(pid) if pid == 0 || self.worker_started(&session_id, pid) => {}
            Ok(_) => return Err(ShareError::new("session-ended", "共享会话已结束")),
            Err(error) => {
                self.worker_fault(&session_id, &format!("worker-start-failed: {error}"));
                return Err(ShareError::new(
                    "worker-start-failed",
                    format!("共享 worker 启动失败: {error}"),
                ));
            }
        }
        Ok(CreatedShare { snapshot, ticket })
    }

    pub(crate) fn claim(
        &self,
        ticket: &str,
        name: &str,
        platform: &str,
        peer: &str,
    ) -> Result<ClaimedShare, ShareError> {
        if !(20..=256).contains(&ticket.len()) {
            return Err(ShareError::new("ticket-invalid", "共享链接无效"));
        }
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        // 就地校验与变更(as_mut, 不 take 腾槽): 槽空窗口没有任何读者受益, 反而在
        // panic(锁中毒恢复后 inner.session=None)或漏写回填时把会话直接蒸发成 worker 孤儿。
        let Some(session) = inner.session.as_mut() else {
            return Err(ShareError::new("ticket-invalid", "共享链接已失效"));
        };
        if session.state != ShareState::WaitingApproval || session.viewer.is_some() {
            return Err(ShareError::new(
                "ticket-consumed",
                "共享链接已被使用，请让宿主重新创建",
            ));
        }
        let expected = digest_text(&["ticket:", ticket]);
        let Some(stored) = session.ticket_digest else {
            return Err(ShareError::new("ticket-invalid", "共享链接已失效"));
        };
        if !constant_time_eq(&stored, &expected) {
            return Err(ShareError::new("ticket-invalid", "共享链接无效"));
        }

        let resume_token = random_token(32);
        let resume_digest = digest_text(&[&session.id, ":resume:", &resume_token]);
        let trusted_device_id = session.trusted_device_id.clone();
        let resume_ttl = if trusted_device_id.is_some() { RESUME_TTL_TRUSTED } else { RESUME_TTL };
        session.ticket_digest = None;
        session.ticket_expires_at = None;
        session.viewer = Some(ViewerSession {
            id: viewer_id(),
            name: clean_label(name),
            platform: clean_platform(platform),
            peer: clean_peer(peer),
            resume_digest,
            trusted_device_id,
            connected_at_ms: unix_ms(),
            resume_expires_at: now + resume_ttl,
            connection_seq: 0,
            connected: false,
        });
        if session.auto_approve_view {
            session.view_approved = true;
            session.view_request_id = None;
            if !grant_control_locked(session, now) {
                session.state = ShareState::ViewOnly;
            }
        } else {
            session.view_request_id = Some(request_id());
        }
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        let session_id = session.id.clone();
        inner.audit.record(
            &session_id,
            "claim",
            "ok",
            format!("viewer={}", platform_name(platform)),
        );
        Self::broadcast_locked(&inner, snapshot.clone());
        Ok(ClaimedShare {
            snapshot,
            resume_token,
        })
    }

    pub(crate) fn authenticate(
        &self,
        session_id: &str,
        resume_token: &str,
    ) -> Result<ViewerAuth, ShareError> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let Some(session) = inner.session.as_mut() else {
            return Err(ShareError::new("session-ended", "共享会话已结束"));
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return Err(ShareError::new("session-ended", "共享会话已结束")
                .with_reason(session.ended_reason.clone()));
        }
        let Some(viewer) = session.viewer.as_mut() else {
            return Err(ShareError::new("viewer-missing", "请先使用共享链接加入"));
        };
        let expected = digest_text(&[session_id, ":resume:", resume_token]);
        if !constant_time_eq(&viewer.resume_digest, &expected) {
            return Err(ShareError::new("resume-invalid", "恢复凭证无效"));
        }
        viewer.resume_expires_at = now + if viewer.trusted_device_id.is_some() {
            RESUME_TTL_TRUSTED
        } else {
            RESUME_TTL
        };
        viewer.connected = true;
        // 连接代际自增(遍2 中低-4): 旧 socket 的断开回报带旧代际, 不会误撤新租约
        viewer.connection_seq = viewer.connection_seq.saturating_add(1);
        // 控制中重连轮换输入代际(2026-12-22 深检存疑项实锤): 浏览器刷新/断线重连后
        // 输入 seq 从头计数, worker 门按 seq 单调判全部 Duplicate, 控制失灵直到
        // 30s 租约过期重授权。此处轮换 epoch 并同步租约, 主进程 reconcile 检测到
        // epoch 变化即重发 EnableInput, worker 门以 last_seq=0 重新武装。
        if session.state == ShareState::InputActive {
            session.epoch = session.epoch.saturating_add(1);
            if let Some(lease) = session.lease.as_mut() {
                lease.epoch = session.epoch;
            }
            session.revision = session.revision.saturating_add(1);
        }
        if session.state == ShareState::Reconnecting {
            // 观看端带着新 WS 回到恢复态: 媒体重连窗口从重连时刻重新计时。离线期间
            // 该窗口不推进(见 tick_locked), 旧 deadline 多半已过期, 不重置会在下一次
            // tick 立即以 media-reconnect-timeout 结束会话。
            session.reconnect_deadline = Some(now + MEDIA_RECONNECT_TTL);
        }
        let viewer_id = viewer.id.clone();
        let connection_seq = viewer.connection_seq;
        let snapshot = session.snapshot(now);
        Ok(ViewerAuth {
            viewer_id,
            connection_seq,
            snapshot,
        })
    }

    /// claim 成功但 HTTP 响应构建失败时的回滚(遍4低6): 恢复票据与"未被领取"
    /// 状态, 让同一共享链接可以重试 claim。仅当会话仍处于本次 claim 刚产生的
    /// 状态(票据已清 + resume 摘要匹配)才回滚, 避免覆盖并发变更。
    pub(crate) fn unclaim(&self, session_id: &str, ticket: &str, resume_token: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        if session.ticket_digest.is_some() {
            return false; // 已被并发操作推进, 不回滚
        }
        let expected_resume = digest_text(&[session_id, ":resume:", resume_token]);
        if !session
            .viewer
            .as_ref()
            .is_some_and(|viewer| constant_time_eq(&viewer.resume_digest, &expected_resume))
        {
            return false;
        }
        session.ticket_digest = Some(digest_text(&["ticket:", ticket]));
        session.ticket_expires_at = Some(now + TICKET_TTL);
        session.viewer = None;
        session.view_request_id = None;
        session.view_approved = false;
        session.revoke_control("claim-rollback");
        session.state = ShareState::WaitingApproval;
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner
            .audit
            .record(session_id, "claim-rollback", "ok", "claim response build failed");
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn approve(
        &self,
        session_id: &str,
        request_id: &str,
        decision: ApproveDecision,
    ) -> Result<PublicSnapshot, ShareError> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = Self::session_mut(&mut inner, session_id)?;
        let audit = match decision {
            ApproveDecision::AllowView => {
                if session.state != ShareState::WaitingApproval
                    || session.view_request_id.as_deref() != Some(request_id)
                {
                    return Err(ShareError::new("request-stale", "观看请求已失效"));
                }
                session.view_approved = true;
                session.view_request_id = None;
                session.paused_reason = None;
                if grant_control_locked(session, now) {
                    (
                        "approve-view",
                        "viewer approved; control granted by host policy",
                    )
                } else {
                    session.state = ShareState::ViewOnly;
                    session.revision = session.revision.saturating_add(1);
                    ("approve-view", "viewer approved")
                }
            }
            ApproveDecision::AllowControl => {
                if session.state != ShareState::ControlRequested
                    || session.control_request_id.as_deref() != Some(request_id)
                {
                    return Err(ShareError::new("request-stale", "控制请求已失效"));
                }
                if session.permission != PermissionMode::ControlRequestable {
                    return Err(ShareError::new(
                        "control-not-requestable",
                        "本次共享未开放控制请求",
                    ));
                }
                if !super::trust::control_trust().allowed {
                    return Err(ShareError::new(
                        "control-not-trusted",
                        super::trust::control_trust().reason.clone(),
                    ));
                }
                let Some(viewer) = session.viewer.as_ref() else {
                    return Err(ShareError::new("viewer-missing", "观看端已离开"));
                };
                session.epoch = session.epoch.saturating_add(1);
                session.lease = Some(ControlLease {
                    controller_id: viewer.id.clone(),
                    epoch: session.epoch,
                    expires_at: now + CONTROL_LEASE_TTL,
                });
                session.control_request_id = None;
                session.control_requested_at = None;
                session.paused_reason = None;
                session.state = ShareState::ControlGranted;
                session.revision = session.revision.saturating_add(1);
                ("approve-control", "lease granted")
            }
            ApproveDecision::Deny => {
                let matches_request = match session.state {
                    ShareState::WaitingApproval => {
                        session.view_request_id.as_deref() == Some(request_id)
                    }
                    ShareState::ControlRequested => {
                        session.control_request_id.as_deref() == Some(request_id)
                    }
                    _ => false,
                };
                if !matches_request {
                    return Err(ShareError::new("request-stale", "批准请求已失效"));
                }
                session.end("host-denied");
                session.revision = session.revision.saturating_add(1);
                ("deny", "host denied request")
            }
        };
        let snapshot = session.snapshot(now);
        inner.audit.record(session_id, audit.0, "ok", audit.1);
        Self::broadcast_locked(&inner, snapshot.clone());
        Ok(snapshot)
    }

    pub(crate) fn request_control(
        &self,
        session_id: &str,
        viewer_id: &str,
        client_revision: u64,
    ) -> Result<PublicSnapshot, ShareError> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = Self::session_mut(&mut inner, session_id)?;
        if !super::trust::control_trust().allowed {
            return Err(ShareError::new(
                "control-not-trusted",
                super::trust::control_trust().reason.clone(),
            ));
        }
        if session.revision != client_revision {
            return Err(ShareError::new(
                "stale-state",
                "共享状态已更新，请等待同步后重试",
            ));
        }
        if session.permission != PermissionMode::ControlRequestable {
            return Err(ShareError::new(
                "control-not-requestable",
                "宿主本次仅允许观看",
            ));
        }
        let Some(viewer) = session.viewer.as_ref() else {
            return Err(ShareError::new("viewer-missing", "观看端已离开"));
        };
        if viewer.id != viewer_id || session.state != ShareState::ViewOnly {
            return Err(ShareError::new(
                "control-state-invalid",
                "当前状态不能请求控制",
            ));
        }
        if session.auto_grant_control {
            if !grant_control_locked(session, now) {
                return Err(ShareError::new(
                    "control-not-trusted",
                    "当前设备没有直接控制权限",
                ));
            }
            let snapshot = session.snapshot(now);
            inner.audit.record(
                session_id,
                "grant-control",
                "ok",
                "trusted device auto-granted control",
            );
            Self::broadcast_locked(&inner, snapshot.clone());
            return Ok(snapshot);
        }
        let request = request_id();
        session.control_request_id = Some(request);
        session.control_requested_at = Some(now);
        session.state = ShareState::ControlRequested;
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            session_id,
            "request-control",
            "ok",
            "awaiting host approval",
        );
        Self::broadcast_locked(&inner, snapshot.clone());
        Ok(snapshot)
    }

    pub(crate) fn release_control(
        &self,
        session_id: &str,
        viewer_id: &str,
    ) -> Result<PublicSnapshot, ShareError> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = Self::session_mut(&mut inner, session_id)?;
        if session.state == ShareState::Ended {
            return Err(ShareError::new("session-ended", "共享会话已结束")
                .with_reason(session.ended_reason.clone()));
        }
        let owns_lease = session.lease.as_ref().is_some_and(|lease| {
            lease.controller_id == viewer_id
                && matches!(
                    session.state,
                    ShareState::ControlGranted | ShareState::InputActive
                )
        });
        if !owns_lease {
            return Err(ShareError::new(
                "control-state-invalid",
                "当前没有可释放的控制权限",
            ));
        }
        session.revoke_control("viewer-released");
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            session_id,
            "release-control",
            "ok",
            "viewer released control",
        );
        Self::broadcast_locked(&inner, snapshot.clone());
        Ok(snapshot)
    }

    /// 手机投屏远程输入许可：控制已批准且该 viewer 是当前控制者。
    /// 接受 ControlGranted 与 InputActive 两态——viewer 收到 control-granted 后会
    /// 自动 start-input 进入 InputActive（viewer.html），只认 ControlGranted 会让
    /// 手机远控链路时序性不可用（遍1 深检 P1）。
    /// 与桌面输入（lease/worker）不同——手机注入走 phone_mirror 自己的通道。
    pub(crate) fn phone_control_epoch(&self, session_id: &str, viewer_id: &str, seq: u64) -> Option<u64> {
        let inner = self.lock();
        let session = Self::session_ref(&inner, session_id).ok()?;
        let viewer = session.viewer.as_ref()?;
        let lease = session.lease.as_ref()?;
        if !matches!(session.state, ShareState::ControlGranted | ShareState::InputActive)
            || viewer.id != viewer_id || viewer.connection_seq != seq
            || lease.controller_id != viewer_id || lease.epoch != session.epoch
            || lease.expires_at <= Instant::now()
        {
            return None;
        }
        Some(lease.epoch)
    }

    pub(crate) fn start_input(
        &self,
        session_id: &str,
        viewer_id: &str,
        epoch: u64,
    ) -> Result<PublicSnapshot, ShareError> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = Self::session_mut(&mut inner, session_id)?;
        if !super::trust::control_trust().allowed {
            return Err(ShareError::new(
                "control-not-trusted",
                super::trust::control_trust().reason.clone(),
            ));
        }
        if session.state != ShareState::ControlGranted {
            return Err(ShareError::new(
                "control-state-invalid",
                "控制尚未获得宿主批准",
            ));
        }
        let Some(lease) = session.lease.as_ref() else {
            return Err(ShareError::new("lease-missing", "控制租约已失效"));
        };
        if lease.controller_id != viewer_id || lease.epoch != epoch || lease.expires_at <= now {
            return Err(ShareError::new("lease-invalid", "控制租约已失效"));
        }
        let worker_ready = session
            .last_worker_heartbeat
            .is_some_and(|at| now.saturating_duration_since(at) <= WORKER_HEARTBEAT_TIMEOUT);
        if !worker_ready || !session.worker_capabilities.input || session.source_revision.is_none()
        {
            return Err(ShareError::new(
                "worker-unavailable",
                "worker 尚未上报可用的输入能力与首帧来源版本，控制不会启用",
            ));
        }
        session.state = ShareState::InputActive;
        session.revision = session.revision.saturating_add(1);
        if let Some(lease) = session.lease.as_mut() {
            lease.expires_at = now + CONTROL_LEASE_TTL;
        }
        let snapshot = session.snapshot(now);
        inner
            .audit
            .record(session_id, "start-input", "ok", "input channel active");
        Self::broadcast_locked(&inner, snapshot.clone());
        Ok(snapshot)
    }

    pub(crate) fn control(
        &self,
        session_id: &str,
        action: ControlAction,
    ) -> Result<PublicSnapshot, ShareError> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = Self::session_mut(&mut inner, session_id)?;
        let audit = match action {
            ControlAction::Pause => {
                if session.state != ShareState::Ended && session.state != ShareState::Suspended {
                    session.revoke_control("paused");
                    session.state = ShareState::Suspended;
                    session.paused_reason = Some("paused".into());
                    session.revision = session.revision.saturating_add(1);
                    Some(("pause", "input released"))
                } else {
                    None
                }
            }
            ControlAction::Resume => {
                if session.state == ShareState::Suspended {
                    let can_view = session.view_approved && session.viewer.is_some();
                    let control_granted = can_view && grant_control_locked(session, now);
                    if !control_granted {
                        session.state = if can_view {
                            ShareState::ViewOnly
                        } else {
                            ShareState::WaitingApproval
                        };
                        session.epoch = session.epoch.saturating_add(1);
                    }
                    session.paused_reason = None;
                    session.reconnect_deadline = None;
                    session.revision = session.revision.saturating_add(1);
                    Some(("resume", "view recovery; control revoked"))
                } else {
                    None
                }
            }
            ControlAction::Revoke => {
                let before = session.state;
                session.revoke_control("revoked");
                if before != session.state {
                    session.revision = session.revision.saturating_add(1);
                    Some(("revoke-control", "input released"))
                } else {
                    None
                }
            }
            ControlAction::End => {
                if session.state != ShareState::Ended {
                    session.end("host-ended");
                    session.revision = session.revision.saturating_add(1);
                    Some(("end", "session ended"))
                } else {
                    None
                }
            }
        };
        let snapshot = session.snapshot(now);
        if let Some((event, detail)) = audit {
            inner.audit.record(session_id, event, "ok", detail);
        }
        Self::broadcast_locked(&inner, snapshot.clone());
        Ok(snapshot)
    }

    /// 观看端主动"断开"(2026-12-30 AirHand 式语义: 控制端离开 = 会话结束, 不再保留
    /// 可恢复占位; 恢复窗口只服务非自愿掉线)。仅当前观看端可结束; 宿主 UI 同步
    /// 收到 ended 态, 发起端自动重连监测把 viewer-ended 视为用户意图不再重连。
    pub(crate) fn viewer_end(&self, session_id: &str, viewer_id: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = match inner.session.as_mut() {
            Some(session)
                if session.id == session_id
                    && session.state != ShareState::Ended
                    && session.viewer.as_ref().is_some_and(|viewer| viewer.id == viewer_id) =>
            {
                session
            }
            _ => return false,
        };
        session.end("viewer-ended");
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner
            .audit
            .record(session_id, "viewer-end", "ok", "viewer left; session ended");
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    /// 宿主当前是否有未结束的会话(自动重连监测据此区分"会话没了"与"被别人占用")。
    pub(crate) fn has_active_session(&self) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        inner
            .session
            .as_ref()
            .is_some_and(|session| session.state != ShareState::Ended)
    }

    /// 发起端自动重连监测: 按创建会话的连接请求定位会话并返回公开快照(含已结束态)。
    /// 只认创建者设备 —— 其他可信设备即使拿到 request_id 也查不到别人的会话。
    /// 会话已被新会话替换(或从未存在)返回 None。
    pub(crate) fn connect_session_status(
        &self,
        request_id: &str,
        requester_device_id: &str,
    ) -> Option<PublicSnapshot> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = inner.session.as_ref()?;
        session
            .connect_origin
            .as_ref()
            .filter(|origin| {
                origin.request_id == request_id && origin.requester_device_id == requester_device_id
            })
            .map(|_| session.snapshot(now))
    }

    /// 控制窗口被用户关闭 → 发起端签名请求结束会话(等价 AirHand 控制端窗口关闭即断开),
    /// 否则会话要等 5 分钟恢复窗口才在宿主侧收尾。同样只认创建者设备。
    pub(crate) fn end_connect_session(
        &self,
        request_id: &str,
        requester_device_id: &str,
        reason: &str,
    ) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = match inner.session.as_mut() {
            Some(session)
                if session.state != ShareState::Ended
                    && session.connect_origin.as_ref().is_some_and(|origin| {
                        origin.request_id == request_id
                            && origin.requester_device_id == requester_device_id
                    }) =>
            {
                session
            }
            _ => return false,
        };
        let ended_session_id = session.id.clone();
        session.end(reason);
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            &ended_session_id,
            "connect-session-end",
            "ok",
            format!("request={request_id} reason={reason}"),
        );
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn touch_viewer(&self, session_id: &str, viewer_id: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        let Some(viewer) = session.viewer.as_mut() else {
            return false;
        };
        if viewer.id != viewer_id {
            return false;
        }
        viewer.resume_expires_at = now + if viewer.trusted_device_id.is_some() {
            RESUME_TTL_TRUSTED
        } else {
            RESUME_TTL
        };
        true
    }

    pub(crate) fn viewer_disconnected(
        &self,
        session_id: &str,
        viewer_id: &str,
        connection_seq: u64,
    ) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = match inner.session.as_mut() {
            Some(session) if session.id == session_id && session.state != ShareState::Ended => {
                session
            }
            _ => return false,
        };
        // 代际不匹配 = 旧 socket 迟到的断开回报(观看端已带新代际重连):
        // 不能撤销新连接的租约/审批(遍2 中低-4)
        let same_viewer = session.viewer.as_ref().is_some_and(|viewer| {
            viewer.id == viewer_id && viewer.connection_seq == connection_seq
        });
        if !same_viewer {
            return false;
        }
        // 观看端 WS 已离开(2026-12-30 用户实锤): 遥测自然停止, 不能再作为存活判据;
        // 媒体重连与遥测超时均以观看端在线为前提(见 tick_locked), 离线期间只由
        // 恢复窗口(resume_expires_at)收尾。此前 ViewOnly 无租约时 last_telemetry_at
        // 残留, 引擎尚未察觉 peer 关闭的窗口内就会被 20s 遥测超时结束会话。
        if let Some(viewer) = session.viewer.as_mut() {
            viewer.connected = false;
        }
        session.last_telemetry_at = None;
        let mut changed = false;
        if session.state == ShareState::ControlRequested {
            session.control_request_id = None;
            session.control_requested_at = None;
            session.state = ShareState::ViewOnly;
            changed = true;
        }
        if session
            .lease
            .as_ref()
            .is_some_and(|lease| lease.controller_id == viewer_id)
        {
            session.revoke_control("viewer-disconnected");
            changed = true;
        }
        if !changed {
            return false;
        }
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner
            .audit
            .record(session_id, "viewer-disconnected", "ok", "input released");
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn worker_started(&self, session_id: &str, pid: u32) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.worker_pid = Some(pid);
        session.worker_started_at_ms = Some(unix_ms());
        if session.last_worker_heartbeat.is_none() {
            session.last_worker_heartbeat = Some(now);
        }
        if session.worker_seq == 0 {
            session.worker_state = "starting".into();
        }
        inner
            .audit
            .record(session_id, "worker-start", "ok", format!("pid={pid}"));
        true
    }

    pub(crate) fn worker_capabilities(
        &self,
        session_id: &str,
        capabilities: super::model::WorkerCapabilityState,
    ) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.worker_capabilities = super::model::WorkerCapabilityState {
            platform: clean_visible(&capabilities.platform, 32, "unknown"),
            reason: clean_visible(&capabilities.reason, 160, "worker capability unavailable"),
            screen_permission: clean_visible(&capabilities.screen_permission, 32, "unknown"),
            input_permission: clean_visible(&capabilities.input_permission, 32, "unknown"),
            ..capabilities
        };
        session.worker_state = "capabilities-reported".into();
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            session_id,
            "worker-capabilities",
            "ok",
            snapshot.capabilities.reason.clone(),
        );
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    /// worker 侧采集能力原始位(深检 P2-41 中途采集中断恢复用): 公开快照的
    /// ShareCapabilities 出于最小暴露原则不携带 capture 字段, 中断检测需要这个
    /// 内部真值。尚未上报过能力时返回 false(配合主进程侧 capture_confirmed
    /// 门控, 不会把"还没开始采集"误判为中断)。
    pub(crate) fn worker_capture_alive(&self, session_id: &str) -> bool {
        let inner = self.lock();
        let Some(session) = inner.session.as_ref() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.worker_capabilities.capture
    }

    /// 输入注入能力异常的降级路径(仅观看, 不结束会话): watchdog 对
    /// Fault{input-unsupported} 的专用分支(二轮深检中低发现)。
    pub(crate) fn worker_input_degraded(&self, session_id: &str, reason: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.worker_capabilities.input = false;
        // InputActive 态下同时撤销租约(遍A低6): 否则租约悬挂, 观看端显示已授权
        // 而按键无效, 且 webrtc 重连会重报 capabilities 使降级反复抖动
        if session.state == ShareState::InputActive {
            session.revoke_control("input-degraded");
        }
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            session_id,
            "input-degraded",
            "warn",
            format!("输入能力降级为仅观看: {reason}"),
        );
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn worker_heartbeat(&self, session_id: &str, seq: u64, state: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.last_worker_heartbeat = Some(now);
        session.worker_seq = seq;
        session.worker_state = clean_detail(state);
        true
    }

    pub(crate) fn worker_first_frame(
        &self,
        session_id: &str,
        source_revision: &str,
        elapsed_ms: u64,
        width: u32,
        height: u32,
    ) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        let source_changed = session.source_revision.as_deref() != Some(source_revision);
        if source_changed && session.source_revision.is_some() {
            session.revoke_control("source-changed");
            session.paused_reason = Some("source-changed".into());
        }
        session.source_revision = Some(clean_visible(source_revision, 96, "unknown"));
        session.worker_state = "streaming".into();
        session.first_frame_width = Some(width);
        session.first_frame_height = Some(height);
        session.first_frame_elapsed_ms = Some(elapsed_ms);
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            session_id,
            "worker-first-frame",
            "ok",
            format!(
                "sourceRevision={} elapsedMs={elapsed_ms} size={width}x{height}",
                clean_detail(source_revision),
            ),
        );
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn worker_released(&self, session_id: &str, epoch: u64, reason: &str) -> bool {
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.worker_state = "released".into();
        inner.audit.record(
            session_id,
            "worker-release-all",
            "ok",
            format!("epoch={epoch} reason={}", clean_detail(reason)),
        );
        true
    }

    // Explicit fields mirror one bounded worker telemetry frame; a wrapper type
    // would add allocation and conversion noise on every heartbeat.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn worker_encode_stats(
        &self,
        session_id: &str,
        frames: u64,
        bytes: u64,
        keyframes: u64,
        width: u32,
        height: u32,
        last_encode_us: u64,
    ) -> Option<MediaQuality> {
        let mut inner = self.lock();
        let session = inner.session.as_mut()?;
        if session.id != session_id || session.state == ShareState::Ended {
            return None;
        }
        session.encoded_frames = frames;
        session.encoded_bytes = bytes;
        session.encoded_keyframes = keyframes;
        session.encode_width = Some(width);
        session.encode_height = Some(height);
        session.last_encode_us = Some(last_encode_us);
        session.last_encode_at_ms = Some(unix_ms());
        session.worker_state = "encoding".into();
        let changed = adapt_quality(
            session,
            last_encode_us > ENCODER_BUDGET_US,
            last_encode_us <= ENCODER_BUDGET_US / 2,
        );
        if let Some(quality) = changed {
            let snapshot = session.snapshot(Instant::now());
            inner.audit.record(
                session_id,
                "quality-adapt",
                "ok",
                format!(
                    "profile={} target={}x{}@{} bitrate={}",
                    quality.profile.as_str(),
                    quality.width,
                    quality.height,
                    quality.fps,
                    quality.bitrate_bps
                ),
            );
            Self::broadcast_locked(&inner, snapshot);
        }
        changed
    }

    // Same rationale as worker_encode_stats: this is a fixed protocol boundary.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn viewer_telemetry(
        &self,
        session_id: &str,
        viewer_id: &str,
        frames_decoded: u64,
        frames_dropped: u64,
        queue_ms: u32,
        rtt_ms: u32,
        bitrate_bps: u64,
    ) -> Option<MediaQuality> {
        let mut inner = self.lock();
        let session = inner.session.as_mut()?;
        if session.id != session_id || session.state == ShareState::Ended {
            return None;
        }
        if !session
            .viewer
            .as_ref()
            .is_some_and(|viewer| viewer.id == viewer_id)
        {
            return None;
        }
        session.viewer_frames_decoded = frames_decoded;
        session.viewer_frames_dropped = frames_dropped;
        session.viewer_queue_ms = queue_ms;
        session.viewer_rtt_ms = rtt_ms;
        session.viewer_bitrate_bps = bitrate_bps;
        session.telemetry_at_ms = Some(unix_ms());
        session.last_telemetry_at = Some(Instant::now());
        // 控制租约随观看端遥测续期(2026-12-16 二轮深检中高发现): 原实现 30s 硬过期
        // 且全库无续期路径, 活跃控制会话每 30s 被收回一次(观看端反复重请求抖动)。
        // 观看端静默时 viewer-telemetry-timeout 分支照常收回控制——安全语义保留。
        if matches!(
            session.state,
            ShareState::ControlGranted | ShareState::InputActive
        ) {
            if let Some(lease) = session.lease.as_mut() {
                lease.expires_at = Instant::now() + CONTROL_LEASE_TTL;
            }
        }
        let target = u64::from(session.quality.bitrate_bps);
        let bad = queue_ms > 250
            || rtt_ms > 450
            || (bitrate_bps > 0 && bitrate_bps.saturating_mul(100) < target.saturating_mul(40));
        let good = queue_ms < 80
            && rtt_ms < 180
            && bitrate_bps.saturating_mul(100) >= target.saturating_mul(65);
        let changed = adapt_quality(session, bad, good);
        if let Some(quality) = changed {
            let snapshot = session.snapshot(Instant::now());
            inner.audit.record(
                session_id,
                "quality-adapt",
                "ok",
                format!(
                    "profile={} target={}x{}@{} bitrate={}",
                    quality.profile.as_str(),
                    quality.width,
                    quality.height,
                    quality.fps,
                    quality.bitrate_bps
                ),
            );
            Self::broadcast_locked(&inner, snapshot);
        }
        changed
    }

    pub(crate) fn worker_webrtc_offer(&self, session_id: &str, sdp: &str) -> bool {
        if sdp.is_empty() || sdp.len() > 128 * 1024 || !sdp.starts_with("v=0") {
            return false;
        }
        let mut inner = self.lock();
        let now = Instant::now();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id
            || session.state == ShareState::Ended
            || !session.view_approved
            || session.viewer.is_none()
            || !media_state_allowed(session.state)
        {
            return false;
        }
        if let Some(code) = dtls_safety_code(sdp) {
            session.safety_code = Some(code);
            session.revision = session.revision.saturating_add(1);
        }
        let snapshot = session.snapshot(now);
        let payload = match serde_json::to_string(&serde_json::json!({
            "v": SHARE_PROTOCOL_VERSION,
            "type": "webrtc-offer",
            "sessionId": session_id,
            "sdp": sdp
        })) {
            Ok(payload) => payload,
            Err(_) => return false,
        };
        inner.last_webrtc_offer = Some((session_id.to_string(), payload.clone()));
        Self::broadcast_locked(&inner, snapshot);
        let _ = inner.realtime.send(payload);
        inner
            .audit
            .record(session_id, "webrtc-offer", "ok", "host offer issued");
        true
    }

    pub(crate) fn worker_webrtc_connected(&self, session_id: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id
            || session.state == ShareState::Ended
            || !media_state_allowed(session.state)
        {
            return false;
        }
        session.worker_capabilities.webrtc = true;
        session.worker_state = "media-connected".into();
        session.last_telemetry_at = Some(now);
        session.paused_reason = None;
        session.reconnect_deadline = None;
        if session.state == ShareState::Reconnecting && !grant_control_locked(session, now) {
            session.state = ShareState::ViewOnly;
        }
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            session_id,
            "webrtc-connected",
            "ok",
            "encrypted media ready",
        );
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn worker_webrtc_disconnected(&self, session_id: &str, reason: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(current) = inner.session.as_ref() else {
            return false;
        };
        if current.id != session_id || current.state == ShareState::Ended {
            return false;
        }
        inner.last_webrtc_offer = None;
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        session.worker_capabilities.webrtc = false;
        session.last_telemetry_at = None;
        session.worker_state = "media-disconnected".into();
        session.safety_code = None;
        session.revoke_control("webrtc-disconnected");
        if session.state == ShareState::ControlRequested {
            session.control_request_id = None;
            session.control_requested_at = None;
        }
        session.state = if session.view_approved && session.viewer.is_some() {
            session.reconnect_deadline = Some(now + MEDIA_RECONNECT_TTL);
            ShareState::Reconnecting
        } else {
            session.reconnect_deadline = None;
            ShareState::WaitingApproval
        };
        session.paused_reason = Some(clean_detail(reason));
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner.audit.record(
            session_id,
            "webrtc-disconnected",
            "error",
            clean_detail(reason),
        );
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn worker_platform_pause(&self, session_id: &str, reason: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.revoke_control(reason);
        session.state = ShareState::Suspended;
        session.paused_reason = Some(clean_detail(reason));
        session.reconnect_deadline = None;
        session.worker_state = "platform-paused".into();
        session.worker_capabilities.webrtc = false;
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner
            .audit
            .record(session_id, "platform-pause", "ok", clean_detail(reason));
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn media_signal_allowed(&self, session_id: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        inner.session.as_ref().is_some_and(|session| {
            session.id == session_id
                && session.view_approved
                && session.viewer.is_some()
                && media_state_allowed(session.state)
        })
    }

    pub(crate) fn subscribe_realtime(&self) -> broadcast::Receiver<String> {
        self.lock().realtime.subscribe()
    }

    pub(crate) fn current_webrtc_offer(&self, session_id: &str) -> Option<String> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = inner.session.as_ref()?;
        if session.id != session_id
            || !session.view_approved
            || session.viewer.is_none()
            || !media_state_allowed(session.state)
        {
            return None;
        }
        inner
            .last_webrtc_offer
            .as_ref()
            .filter(|(offer_session, _)| offer_session == session_id)
            .map(|(_, payload)| payload.clone())
    }

    pub(crate) fn worker_fault(&self, session_id: &str, reason: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.end("worker-fault");
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner
            .audit
            .record(session_id, "worker-fault", "error", clean_detail(reason));
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    /// worker 优雅退出(退出码 success)但宿主并未发起 stop: 会话同样要立即收尾,
    /// 不留 TTL 占位(遍2 低-10)。ended 原因/审计与 worker_fault 分开, 便于区分
    /// "worker 主动退出"与"worker 异常"。
    pub(crate) fn worker_exited(&self, session_id: &str, reason: &str) -> bool {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(session) = inner.session.as_mut() else {
            return false;
        };
        if session.id != session_id || session.state == ShareState::Ended {
            return false;
        }
        session.end("worker-exited");
        session.revision = session.revision.saturating_add(1);
        let snapshot = session.snapshot(now);
        inner
            .audit
            .record(session_id, "worker-exited", "ok", clean_detail(reason));
        Self::broadcast_locked(&inner, snapshot);
        true
    }

    pub(crate) fn status(&self) -> Option<PublicSnapshot> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        inner.session.as_ref().map(|session| session.snapshot(now))
    }

    pub(crate) fn current_snapshot(&self) -> Option<PublicSnapshot> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        inner.session.as_ref().map(|session| session.snapshot(now))
    }

    /// 测试时钟: 以给定时刻推进超时判定(恢复窗口/媒体重连/遥测超时), 生产路径
    /// 的 status()/current_snapshot() 恒用 Instant::now()。
    #[cfg(test)]
    pub(crate) fn tick_at(&self, now: Instant) -> Option<PublicSnapshot> {
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        inner.session.as_ref().map(|session| session.snapshot(now))
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<PublicSnapshot> {
        self.lock().events.subscribe()
    }

    pub(crate) fn diagnostics(&self, session_id: Option<&str>) -> serde_json::Value {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::tick_locked(&mut inner, now);
        let session = inner.session.as_ref();
        serde_json::json!({
            "ok": true,
            "build": "share-desktop/lan-v6",
            "protocolVersion": SHARE_PROTOCOL_VERSION,
            "available": true,
            "controlTrusted": super::trust::control_trust().allowed,
            "controlTrustReason": super::trust::control_trust().reason,
            "mediaWorker": {
                "processConnected": session.and_then(|s| s.last_worker_heartbeat)
                    .is_some_and(|at| now.saturating_duration_since(at) <= WORKER_HEARTBEAT_TIMEOUT),
                "connected": session.and_then(|s| s.last_worker_heartbeat)
                    .is_some_and(|at| now.saturating_duration_since(at) <= WORKER_HEARTBEAT_TIMEOUT),
                "mediaReady": session.is_some_and(|s| {
                    s.last_worker_heartbeat
                        .is_some_and(|at| now.saturating_duration_since(at) <= WORKER_HEARTBEAT_TIMEOUT)
                        && s.worker_capabilities.capture
                        && s.worker_capabilities.encode
                        && s.worker_capabilities.webrtc
                }),
                "pid": session.and_then(|s| s.worker_pid),
                "startedAtMs": session.and_then(|s| s.worker_started_at_ms),
                "state": session.map(|s| s.worker_state.clone()).unwrap_or_else(|| "stopped".into()),
                "seq": session.map(|s| s.worker_seq).unwrap_or(0),
                "capture": capability_label(session.is_some_and(|s| s.worker_capabilities.capture)),
                "encode": capability_label(session.is_some_and(|s| s.worker_capabilities.encode)),
                "webrtc": capability_label(session.is_some_and(|s| s.worker_capabilities.webrtc)),
                "input": capability_label(session.is_some_and(|s| s.worker_capabilities.input)),
                "reason": session.map(|s| s.worker_capabilities.reason.clone()).unwrap_or_default(),
                "screenPermission": session.map(|s| s.worker_capabilities.screen_permission.clone()).unwrap_or_else(|| "unknown".into()),
                "inputPermission": session.map(|s| s.worker_capabilities.input_permission.clone()).unwrap_or_else(|| "unknown".into())
            },
            "firstFrame": session.and_then(|s| s.first_frame_width.zip(s.first_frame_height).map(|(width, height)| serde_json::json!({
                "width": width,
                "height": height,
                "elapsedMs": s.first_frame_elapsed_ms
            }))),
            "encode": session.map(|s| serde_json::json!({
                "frames": s.encoded_frames,
                "bytes": s.encoded_bytes,
                "keyframes": s.encoded_keyframes,
                "width": s.encode_width,
                "height": s.encode_height,
                "lastEncodeUs": s.last_encode_us,
                "lastEncodeAtMs": s.last_encode_at_ms
            })),
            "stream": session.map(|_| serde_json::json!({
                "targetBitrateBps": session.map(|s| s.quality.bitrate_bps).unwrap_or_default(),
                "targetFps": session.map(|s| s.quality.fps).unwrap_or_default(),
                "targetWidth": session.map(|s| s.quality.width).unwrap_or_default(),
                "targetHeight": session.map(|s| s.quality.height).unwrap_or_default(),
                "profile": session.map(|s| s.quality.profile.as_str()).unwrap_or("idle")
            })),
            "viewerTelemetry": session.map(|s| serde_json::json!({
                "framesDecoded": s.viewer_frames_decoded,
                "framesDropped": s.viewer_frames_dropped,
                "queueMs": s.viewer_queue_ms,
                "rttMs": s.viewer_rtt_ms,
                "bitrateBps": s.viewer_bitrate_bps,
                "updatedAtMs": s.telemetry_at_ms
            })),
            "session": session.map(|s| s.snapshot(now)),
            "auditFile": inner.audit.path().map(|path| path.to_string_lossy().to_string()),
            "auditDropped": inner.audit.dropped(),
            "audit": inner.audit.recent(session_id, 80),
        })
    }

    #[cfg_attr(not(any(feature = "share-device-id", test)), allow(dead_code))]
    pub(crate) fn record_identity_audit(
        &self,
        action: &str,
        outcome: &str,
        detail: impl Into<String>,
    ) {
        let mut inner = self.lock();
        inner
            .audit
            .record("device-identity", action, outcome, detail);
    }

    pub(crate) fn end_for_service_stop(&self) {
        let now = Instant::now();
        let audit_sink = {
            let mut inner = self.lock();
            let change = if let Some(session) = inner.session.as_mut() {
                if session.state == ShareState::Ended {
                    None
                } else {
                    session.end("service-stopped");
                    session.revision = session.revision.saturating_add(1);
                    Some((session.id.clone(), session.snapshot(now)))
                }
            } else {
                None
            };
            let Some((session_id, snapshot)) = change else {
                return;
            };
            inner.audit.record(
                &session_id,
                "service-stop",
                "ok",
                "session ended with local service",
            );
                Self::broadcast_locked(&inner, snapshot);
            // 锁内只取 flush 句柄: 落盘等待最长 800ms, 必须在锁外进行
            // (遍2 低-9), 否则停服瞬间整个共享域请求被串行卡住
            inner.audit.sink_handle()
        };
        if let Some(sink) = audit_sink {
            sink.flush();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn session_ref<'a>(inner: &'a Inner, wanted: &str) -> Result<&'a Session, ShareError> {
        let session = inner
            .session
            .as_ref()
            .ok_or_else(|| ShareError::new("session-missing", "共享会话不存在"))?;
        if session.id != wanted {
            return Err(ShareError::new("session-missing", "共享会话不存在"));
        }
        Ok(session)
    }

    fn session_mut<'a>(inner: &'a mut Inner, wanted: &str) -> Result<&'a mut Session, ShareError> {
        let session = inner
            .session
            .as_mut()
            .ok_or_else(|| ShareError::new("session-missing", "共享会话不存在"))?;
        if session.id != wanted {
            return Err(ShareError::new("session-missing", "共享会话不存在"));
        }
        Ok(session)
    }

    fn tick_locked(inner: &mut Inner, now: Instant) {
        let change = if let Some(session) = inner.session.as_mut() {
            if session.state == ShareState::Ended {
                None
            } else if session
                .viewer
                .as_ref()
                .is_some_and(|viewer| viewer.resume_expires_at <= now)
            {
                session.end("resume-expired");
                session.revision = session.revision.saturating_add(1);
                Some((
                    session.id.clone(),
                    "resume-expired",
                    "ok",
                    "viewer recovery window elapsed",
                    session.snapshot(now),
                ))
            } else if session.viewer.is_none()
                && session
                    .ticket_expires_at
                    .is_some_and(|expires| expires <= now)
            {
                session.end("ticket-expired");
                session.revision = session.revision.saturating_add(1);
                Some((
                    session.id.clone(),
                    "ticket-expired",
                    "ok",
                    "unclaimed ticket expired",
                    session.snapshot(now),
                ))
            } else if session
                .lease
                .as_ref()
                .is_some_and(|lease| lease.expires_at <= now)
            {
                session.revoke_control("control-lease-expired");
                session.revision = session.revision.saturating_add(1);
                Some((
                    session.id.clone(),
                    "lease-expired",
                    "ok",
                    "input released",
                    session.snapshot(now),
                ))
            } else if session.state == ShareState::InputActive
                && session
                    .last_worker_heartbeat
                    .is_none_or(|at| now.saturating_duration_since(at) > WORKER_HEARTBEAT_TIMEOUT)
            {
                session.end("worker-heartbeat-lost");
                session.revision = session.revision.saturating_add(1);
                Some((
                    session.id.clone(),
                    "worker-heartbeat-lost",
                    "error",
                    "input released",
                    session.snapshot(now),
                ))
            } else if session.worker_capabilities.webrtc
                && media_state_allowed(session.state)
                && viewer_online(session)
                && session
                    .last_telemetry_at
                    .is_some_and(|at| now.saturating_duration_since(at) > Duration::from_secs(20))
            {
                session.end("viewer-telemetry-timeout");
                session.revision = session.revision.saturating_add(1);
                Some((
                    session.id.clone(),
                    "viewer-telemetry-timeout",
                    "error",
                    "viewer telemetry stopped",
                    session.snapshot(now),
                ))
            } else if session.state == ShareState::ControlRequested
                && session
                    .control_requested_at
                    .and_then(|at| at.checked_add(CONTROL_REQUEST_TTL))
                    .is_some_and(|deadline| deadline <= now)
            {
                session.state = ShareState::ViewOnly;
                session.control_request_id = None;
                session.control_requested_at = None;
                session.revision = session.revision.saturating_add(1);
                Some((
                    session.id.clone(),
                    "control-request-expired",
                    "ok",
                    "request expired",
                    session.snapshot(now),
                ))
            } else if session.state == ShareState::Reconnecting
                && viewer_online(session)
                && session
                    .reconnect_deadline
                    .is_some_and(|deadline| deadline <= now)
            {
                // 仅观看端在线时计时: 观看端点"断开"必然拆掉引擎 peer 进入
                // Reconnecting, 若照常 60s 收尾, 承诺的 5 分钟恢复窗口内重连只会
                // 得到"共享会话已结束"(2026-12-30 用户截图)。离线期间交给
                // resume-expired; 重连(authenticate)时窗口重新计时。
                session.end("media-reconnect-timeout");
                session.revision = session.revision.saturating_add(1);
                Some((
                    session.id.clone(),
                    "media-reconnect-timeout",
                    "error",
                    "media recovery window elapsed",
                    session.snapshot(now),
                ))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((session_id, action, outcome, detail, snapshot)) = change {
                inner.audit.record(&session_id, action, outcome, detail);
            Self::broadcast_locked(inner, snapshot);
        }
    }

    fn broadcast_locked(inner: &Inner, snapshot: PublicSnapshot) {
        let _ = inner.events.send(snapshot);
    }
}

pub(crate) fn supervisor() -> &'static ShareSupervisor {
    static SUPERVISOR: OnceLock<ShareSupervisor> = OnceLock::new();
    SUPERVISOR.get_or_init(ShareSupervisor::persistent)
}

fn default_audit_path() -> std::path::PathBuf {
    if cfg!(test) {
        return std::env::temp_dir()
            .join(format!("ccflash-share-audit-{}.jsonl", std::process::id()));
    }
    crate::server::share_pref_file().with_file_name("share-audit-v5.jsonl")
}

fn source_name(source: ShareSource) -> &'static str {
    match source {
        ShareSource::Screen => "screen",
        ShareSource::Window => "window",
    }
}

fn permission_name(permission: PermissionMode) -> &'static str {
    match permission {
        PermissionMode::ViewOnly => "view-only",
        PermissionMode::ControlRequestable => "control-requestable",
    }
}

fn grant_control_locked(session: &mut Session, now: Instant) -> bool {
    if !session.auto_grant_control
        || session.permission != PermissionMode::ControlRequestable
        || !super::trust::control_trust().allowed
    {
        return false;
    }
    let Some(viewer) = session.viewer.as_ref() else {
        return false;
    };
    session.epoch = session.epoch.saturating_add(1);
    session.lease = Some(ControlLease {
        controller_id: viewer.id.clone(),
        epoch: session.epoch,
        expires_at: now + CONTROL_LEASE_TTL,
    });
    session.control_request_id = None;
    session.control_requested_at = None;
    session.paused_reason = None;
    session.state = ShareState::ControlGranted;
    session.revision = session.revision.saturating_add(1);
    true
}

fn adapt_quality(session: &mut Session, bad: bool, good: bool) -> Option<MediaQuality> {
    if bad {
        session.quality_good_samples = 0;
        session.quality_bad_samples = session.quality_bad_samples.saturating_add(1);
        if session.quality_bad_samples >= QUALITY_BAD_SAMPLE_LIMIT {
            session.quality_bad_samples = 0;
            if let Some(quality) = session.quality.degrade() {
                session.quality = quality;
                session.revision = session.revision.saturating_add(1);
                return Some(quality);
            }
        }
        return None;
    }
    if good {
        session.quality_bad_samples = session.quality_bad_samples.saturating_sub(1);
        session.quality_good_samples = session.quality_good_samples.saturating_add(1);
        if session.quality_good_samples >= QUALITY_GOOD_SAMPLE_LIMIT {
            session.quality_good_samples = 0;
            if let Some(quality) = session.quality.recover() {
                session.quality = quality;
                session.revision = session.revision.saturating_add(1);
                return Some(quality);
            }
        }
    } else {
        session.quality_good_samples = 0;
    }
    None
}

fn platform_name(value: &str) -> &'static str {
    let lower = value.to_ascii_lowercase();
    if lower.contains("iphone") || lower.contains("ipad") || lower.contains("ios") {
        "ios"
    } else if lower.contains("android") {
        "android"
    } else if lower.contains("mac") {
        "macos"
    } else if lower.contains("windows") {
        "windows"
    } else if lower.contains("linux") {
        "linux"
    } else {
        "browser"
    }
}

fn clean_label(value: &str) -> String {
    clean_visible(value, 48, "浏览器会话")
}

fn clean_platform(value: &str) -> String {
    platform_name(value).to_string()
}

fn clean_peer(value: &str) -> String {
    let clean = clean_visible(value, 64, "unknown");
    if clean == "unknown" {
        clean
    } else {
        crate::server::mask_pin(&clean)
    }
}

#[allow(dead_code)]
fn clean_detail(value: &str) -> String {
    clean_visible(value, 160, "worker fault")
}

fn capability_label(ready: bool) -> &'static str {
    if ready {
        "ready"
    } else {
        "unavailable"
    }
}

fn media_state_allowed(state: ShareState) -> bool {
    matches!(
        state,
        ShareState::ViewOnly
            | ShareState::ControlRequested
            | ShareState::ControlGranted
            | ShareState::InputActive
            | ShareState::Reconnecting
    )
}

/// 观看端 WS 当前在线(已 authenticate 且尚未 viewer_disconnected)。媒体重连与
/// 遥测超时只在在线时计时: 离线期间没有重连/遥测活动可言, 由恢复窗口统一收尾。
fn viewer_online(session: &Session) -> bool {
    session
        .viewer
        .as_ref()
        .is_some_and(|viewer| viewer.connected)
}

fn dtls_safety_code(sdp: &str) -> Option<String> {
    let fingerprint = sdp.lines().find_map(|line| {
        line.trim()
            .strip_prefix("a=fingerprint:")
            .and_then(|value| value.split_once(' '))
            .map(|(_, fingerprint)| fingerprint.trim())
    })?;
    let hex: String = fingerprint
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .collect();
    let tail = hex.get(hex.len().checked_sub(8)?..)?.to_ascii_uppercase();
    Some(format!("{}-{}", &tail[..4], &tail[4..]))
}

fn clean_visible(value: &str, max_chars: usize, fallback: &str) -> String {
    let clean: String = value
        .chars()
        .filter(|ch| {
            !ch.is_control() && !matches!(*ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .take(max_chars)
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}
