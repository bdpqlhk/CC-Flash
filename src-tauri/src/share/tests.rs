use super::model::{
    MediaQuality, PermissionMode, ShareSource, ShareState, WorkerCapabilityState, RESUME_TTL,
};
use super::supervisor::{ApproveDecision, ControlAction, ShareAppearance, ShareSupervisor};
use crate::test_support::state_lock;
use super::worker_protocol::{
    parse_worker_command, parse_worker_event, WorkerCommand, WorkerEvent,
};
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// 测试进程不跑 lib::run(), trust_hook 保持"未注入"默认拒绝 —— 控制链路测试
/// 按生产真机语义注入放行(生产注入点见 lib.rs run(); OnceLock 幂等, 重复 set 无害)。
fn inject_trust_hook() {
    #[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
    crate::protocol::trust_hook::set(|| (true, String::new()));
}

/// 能力包懒加载端到端(#[ignore]: 需网络, 手动跑):
///   cargo test -p wlan-flash-transfer-tauri --lib -- --ignored engine_pack_downloads
/// desktop-engine/ 已上传内置默认仓库时直接跑; 未上传时可指本地模拟仓库:
///   CCFLASH_ENGINE_REPO=http://127.0.0.1:<port> cargo test ... (同上, env 优先)
/// 覆盖: 下载 → sha256 校验 → zstd 解压 → chmod → 安装标记 → 引擎 --list-sources 可执行。
#[test]
#[ignore]
fn engine_pack_downloads_installs_and_runs() {
    use std::process::Command as StdCommand;

    // env 可选: 有则覆盖组件仓库(本地模拟源), 无则走内置默认仓库。
    if let Ok(repo) = std::env::var("CCFLASH_ENGINE_REPO") {
        std::env::set_var("CCFLASH_COMPONENT_REPO_URL", &repo);
    } else {
        std::env::remove_var("CCFLASH_COMPONENT_REPO_URL");
    }
    let dir = std::env::temp_dir().join(format!("ccflash-engine-pack-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp data dir");
    std::env::remove_var("CCFLASH_ENGINE_PATH");
    crate::engine_pack::set_data_dir(dir.clone());

    let engine = crate::engine_pack::ensure_engine_resolved().expect("ensure_engine_resolved 完整链路");
    assert!(engine.is_file(), "引擎二进制应落盘: {engine:?}");
    assert!(crate::engine_pack::engine_available(&dir), "安装标记应存在");

    // 引擎可执行: --list-sources 一次性子命令
    let output = StdCommand::new(&engine).arg("--list-sources").output().expect("run engine");
    assert!(output.status.success(), "引擎 --list-sources 应成功");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("monitors"), "引擎应输出共享来源 JSON: {stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}

fn create_control_requestable() -> (ShareSupervisor, String, String) {
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create(
            ShareSource::Screen,
            PermissionMode::ControlRequestable,
            Some("主屏幕".into()),
        )
        .expect("create");
    let claimed = supervisor
        .claim(
            &created.ticket,
            "Chrome 浏览器",
            "Mozilla/5.0 Chrome/120 Macintosh",
            "192.168.1.30",
        )
        .expect("claim");
    (
        supervisor,
        claimed.snapshot.session_id,
        claimed.resume_token,
    )
}

#[test]
fn delayed_share_after_service_restart_does_not_create_session() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let error = supervisor
        .create_with_target_and_theme(
            crate::server::ShareAdmission::stale_for_test(),
            ShareSource::Screen,
            PermissionMode::ViewOnly,
            None,
            None,
            MediaQuality::saver(),
            ShareAppearance::default(),
        )
        .err()
        .expect("an old request must not be admitted");
    assert_eq!(error.code, "service-stopped");
    assert!(supervisor.status().is_none());
}

#[test]
fn created_session_snapshot_carries_host_appearance() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_with_target_and_theme(
            crate::server::ShareAdmission::for_test(),
            ShareSource::Screen,
            PermissionMode::ViewOnly,
            Some("主屏幕".into()),
            None,
            MediaQuality::saver(),
            ShareAppearance {
                ui_theme: Some("mint".into()),
                ui_mode: Some("light".into()),
            },
        )
        .expect("create themed session");
    assert_eq!(created.snapshot.ui_theme.as_deref(), Some("mint"));
    assert_eq!(created.snapshot.ui_mode.as_deref(), Some("light"));
    let _ = supervisor.control(&created.snapshot.session_id, ControlAction::End);
}

fn mark_input_ready(supervisor: &ShareSupervisor, session_id: &str) {
    assert!(supervisor.worker_heartbeat(session_id, 1, "prepared"));
    assert!(supervisor.worker_first_frame(session_id, "1920x1080:1", 20, 1920, 1080));
    assert!(supervisor.worker_capabilities(
        session_id,
        WorkerCapabilityState {
            capture: true,
            encode: true,
            webrtc: true,
            input: true,
            platform: "test".into(),
            reason: "test worker ready".into(),
            screen_permission: "granted".into(),
            input_permission: "granted".into(),
        },
    ));
}

/// 可信直连来源(自动重连监测的绑定键); 单测里 request_id 取唯一值即可。
fn test_origin() -> super::model::TrustedConnectOrigin {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    super::model::TrustedConnectOrigin {
        request_id: format!("cx_test_{}", SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
        requester_device_id: "dev_requester".into(),
    }
}

#[test]
fn ticket_can_only_be_claimed_once() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create(ShareSource::Screen, PermissionMode::ViewOnly, None)
        .expect("create");
    supervisor
        .claim(&created.ticket, "浏览器", "Chrome", "192.168.1.2")
        .expect("first claim");
    let second = supervisor.claim(&created.ticket, "攻击者", "Chrome", "192.168.1.3");
    assert_eq!(
        second.expect_err("ticket must be consumed").code,
        "ticket-consumed"
    );
}

#[test]
fn resume_only_authenticates_and_never_elevates_permission() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    let before = supervisor.status().expect("session");
    assert_eq!(before.state, ShareState::WaitingApproval);
    let auth = supervisor
        .authenticate(&session_id, &resume)
        .expect("resume auth");
    assert_eq!(auth.snapshot.state, ShareState::WaitingApproval);
    assert!(!auth.snapshot.capabilities.request_control);
    let after = supervisor.status().expect("session");
    assert_eq!(after.state, ShareState::WaitingApproval);
    assert_eq!(after.epoch, before.epoch);
}

#[test]
fn control_is_disabled_until_view_and_control_are_approved_twice() {
    let _state = state_lock();
    inject_trust_hook();
    let (supervisor, session_id, resume) = create_control_requestable();
    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    let waiting = auth.snapshot;
    let refused = supervisor
        .request_control(&session_id, &auth.viewer_id, waiting.revision)
        .expect_err("view approval missing");
    assert_eq!(refused.code, "control-state-invalid");

    let view_request = waiting.request_id.expect("view request");
    let view_only = supervisor
        .approve(&session_id, &view_request, ApproveDecision::AllowView)
        .expect("allow view");
    assert_eq!(view_only.state, ShareState::ViewOnly);
    assert!(view_only.capabilities.request_control);

    let requested = supervisor
        .request_control(&session_id, &auth.viewer_id, view_only.revision)
        .expect("request control");
    assert_eq!(requested.state, ShareState::ControlRequested);
    let control_request = requested.request_id.expect("control request");
    let granted = supervisor
        .approve(&session_id, &control_request, ApproveDecision::AllowControl)
        .expect("allow control");
    assert_eq!(granted.state, ShareState::ControlGranted);
    assert!(granted.epoch > requested.epoch);
    let released = supervisor
        .release_control(&session_id, &auth.viewer_id)
        .expect("release control");
    assert_eq!(released.state, ShareState::ViewOnly);
    assert!(!released.capabilities.input);
    assert!(released.epoch > granted.epoch);
}

#[test]
fn control_share_grants_control_after_single_view_approval() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_with_target(
            ShareSource::Screen,
            PermissionMode::ControlRequestable,
            Some("主屏幕".into()),
            None,
            MediaQuality::saver(),
        )
        .expect("create");
    let claimed = supervisor
        .claim(
            &created.ticket,
            "Chrome 浏览器",
            "Mozilla/5.0 Chrome/120 Macintosh",
            "192.168.1.30",
        )
        .expect("claim");
    let request_id = claimed.snapshot.request_id.expect("view request");
    let granted = supervisor
        .approve(
            &claimed.snapshot.session_id,
            &request_id,
            ApproveDecision::AllowView,
        )
        .expect("allow view and control");
    assert_eq!(granted.state, ShareState::ControlGranted);
    assert!(granted.capabilities.view);
    assert!(!granted.capabilities.input);
}

#[test]
fn trusted_connection_auto_approves_view_and_control_on_claim() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_trusted_with_target(
            crate::server::ShareAdmission::for_test(),
            ShareSource::Screen,
            PermissionMode::ControlRequestable,
            Some("可信设备连接".into()),
            None,
            MediaQuality::saver(),
            test_origin(),
            Some("test-device-001".into()),
        )
        .expect("create trusted");
    let claimed = supervisor
        .claim(&created.ticket, "可信控制端", "macos", "100.64.1.20")
        .expect("claim trusted");
    assert_eq!(claimed.snapshot.state, ShareState::ControlGranted);
    assert!(claimed.snapshot.trusted_auto_control);
    assert!(claimed.snapshot.capabilities.view);
    assert_eq!(claimed.snapshot.request_id, None);
}

#[test]
fn trusted_resume_keeps_control_lease_epoch_consistent() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_trusted_with_target(
            crate::server::ShareAdmission::for_test(),
            ShareSource::Screen,
            PermissionMode::ControlRequestable,
            Some("连接码控制".into()),
            None,
            MediaQuality::hd(),
            test_origin(),
            None,
        )
        .expect("create trusted");
    let claimed = supervisor
        .claim(&created.ticket, "可信控制端", "macos", "100.64.1.20")
        .expect("claim trusted");
    let session_id = claimed.snapshot.session_id.clone();
    let viewer_id = claimed.snapshot.viewer.as_ref().expect("viewer").id.clone();
    mark_input_ready(&supervisor, &session_id);

    let paused = supervisor
        .control(&session_id, ControlAction::Pause)
        .expect("pause");
    assert_eq!(paused.state, ShareState::Suspended);
    let resumed = supervisor
        .control(&session_id, ControlAction::Resume)
        .expect("resume");
    assert_eq!(resumed.state, ShareState::ControlGranted);
    assert_eq!(
        supervisor
            .start_input(&session_id, &viewer_id, resumed.epoch)
            .expect("resumed lease must accept input")
            .state,
        ShareState::InputActive
    );
}

#[test]
fn hd_quality_is_exposed_and_degrades_under_encoder_pressure() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_with_target(
            ShareSource::Screen,
            PermissionMode::ViewOnly,
            Some("主屏幕".into()),
            None,
            MediaQuality::hd(),
        )
        .expect("create hd");
    let claimed = supervisor
        .claim(
            &created.ticket,
            "Chrome 浏览器",
            "Mozilla/5.0 Chrome/120 Macintosh",
            "192.168.1.30",
        )
        .expect("claim");
    assert_eq!(claimed.snapshot.metrics.target_width, 2560);
    assert_eq!(claimed.snapshot.metrics.target_height, 1440);
    assert_eq!(claimed.snapshot.metrics.target_fps, 60);
    assert_eq!(claimed.snapshot.metrics.target_bitrate_bps, 16_000_000);

    for _ in 0..2 {
        assert_eq!(
            supervisor.worker_encode_stats(
                &claimed.snapshot.session_id,
                30,
                1_000_000,
                1,
                1920,
                1080,
                31_000,
            ),
            None
        );
    }
    assert_eq!(
        supervisor.worker_encode_stats(
            &claimed.snapshot.session_id,
            30,
            1_000_000,
            1,
            1920,
            1080,
            31_000,
        ),
        Some(MediaQuality::fluid())
    );
    let status = supervisor.status().expect("session");
    assert_eq!(status.metrics.target_fps, 60);
    assert_eq!(status.metrics.target_bitrate_bps, 8_000_000);
}

#[test]
fn weak_network_degrades_quality_after_three_samples() {
    let _state = state_lock();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_with_target(
            ShareSource::Screen,
            PermissionMode::ViewOnly,
            Some("主屏幕".into()),
            None,
            MediaQuality::hd(),
        )
        .expect("create hd");
    let claimed = supervisor
        .claim(
            &created.ticket,
            "Chrome 浏览器",
            "Mozilla/5.0 Chrome/120 Macintosh",
            "192.168.1.30",
        )
        .expect("claim");
    let auth = supervisor
        .authenticate(&claimed.snapshot.session_id, &claimed.resume_token)
        .expect("auth");
    for _ in 0..2 {
        assert_eq!(
            supervisor.viewer_telemetry(
                &claimed.snapshot.session_id,
                &auth.viewer_id,
                100,
                10,
                400,
                600,
                1_000_000,
            ),
            None
        );
    }
    assert!(supervisor
        .viewer_telemetry(
            &claimed.snapshot.session_id,
            &auth.viewer_id,
            100,
            10,
            400,
            600,
            1_000_000,
        )
        .is_some());
    assert_eq!(supervisor.status().expect("session").metrics.target_fps, 60);
    assert_eq!(
        supervisor
            .status()
            .expect("session")
            .metrics
            .target_bitrate_bps,
        8_000_000
    );
}

#[test]
fn webrtc_offer_requires_approval_and_disconnect_fails_closed() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    let mut realtime = supervisor.subscribe_realtime();
    let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\na=fingerprint:sha-256 AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99\r\n";
    assert!(!supervisor.worker_webrtc_offer(&session_id, sdp));

    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    let waiting = auth.snapshot;
    supervisor
        .approve(
            &session_id,
            waiting.request_id.as_deref().expect("view request"),
            ApproveDecision::AllowView,
        )
        .expect("view");
    assert!(supervisor.media_signal_allowed(&session_id));
    assert!(supervisor.worker_webrtc_offer(&session_id, sdp));
    let payload: serde_json::Value =
        serde_json::from_str(&realtime.try_recv().expect("offer")).expect("json");
    assert_eq!(payload["type"], "webrtc-offer");
    assert_eq!(payload["sessionId"], session_id);
    assert_eq!(
        supervisor.status().expect("session").safety_code.as_deref(),
        Some("6677-8899")
    );
    assert!(supervisor.current_webrtc_offer(&session_id).is_some());

    mark_input_ready(&supervisor, &session_id);
    assert!(supervisor.worker_webrtc_connected(&session_id));
    let _ = supervisor.viewer_telemetry(&session_id, &auth.viewer_id, 90, 2, 18, 42, 2_400_000);
    let connected = supervisor.status().expect("session");
    assert!(connected.capabilities.media);
    assert_eq!(connected.metrics.target_bitrate_bps, 2_500_000);
    assert_eq!(connected.metrics.target_fps, 15);
    assert_eq!(connected.metrics.viewer_rtt_ms, 42);
    assert!(supervisor.worker_webrtc_disconnected(&session_id, "peer-connection-state"));
    let failed = supervisor.status().expect("session");
    assert_eq!(failed.state, ShareState::Reconnecting);
    assert!(!failed.capabilities.media);
    assert_eq!(
        failed.paused_reason.as_deref(),
        Some("peer-connection-state")
    );
    assert!(supervisor.current_webrtc_offer(&session_id).is_none());
    assert!(supervisor.worker_webrtc_connected(&session_id));
    assert_eq!(
        supervisor.status().expect("session").state,
        ShareState::ViewOnly
    );
}

#[test]
fn source_revision_change_releases_active_control() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    let waiting = auth.snapshot;
    let view_only = supervisor
        .approve(
            &session_id,
            waiting.request_id.as_deref().expect("view request"),
            ApproveDecision::AllowView,
        )
        .expect("view");
    let requested = supervisor
        .request_control(&session_id, &auth.viewer_id, view_only.revision)
        .expect("request");
    let granted = supervisor
        .approve(
            &session_id,
            requested.request_id.as_deref().expect("control request"),
            ApproveDecision::AllowControl,
        )
        .expect("grant");
    mark_input_ready(&supervisor, &session_id);
    let active = supervisor
        .start_input(&session_id, &auth.viewer_id, granted.epoch)
        .expect("input");
    assert_eq!(active.state, ShareState::InputActive);
    assert!(supervisor.worker_first_frame(&session_id, "1280x720:2", 30, 1280, 720));
    let changed = supervisor.status().expect("session");
    assert_eq!(changed.state, ShareState::ViewOnly);
    assert!(!changed.capabilities.input);
    assert_eq!(changed.paused_reason.as_deref(), Some("source-changed"));
}

#[test]
fn input_stays_off_without_worker_heartbeat() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    let waiting = auth.snapshot;
    let view_only = supervisor
        .approve(
            &session_id,
            waiting.request_id.as_deref().expect("view request"),
            ApproveDecision::AllowView,
        )
        .expect("view");
    let requested = supervisor
        .request_control(&session_id, &auth.viewer_id, view_only.revision)
        .expect("request");
    let granted = supervisor
        .approve(
            &session_id,
            requested.request_id.as_deref().expect("control request"),
            ApproveDecision::AllowControl,
        )
        .expect("grant");
    let error = supervisor
        .start_input(&session_id, &auth.viewer_id, granted.epoch)
        .expect_err("worker missing");
    assert_eq!(error.code, "worker-unavailable");
    assert_eq!(
        supervisor.status().expect("session").state,
        ShareState::ControlGranted
    );
}

#[test]
fn heartbeat_alone_cannot_enable_input_without_capability() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    let waiting = auth.snapshot;
    let view_only = supervisor
        .approve(
            &session_id,
            waiting.request_id.as_deref().expect("view request"),
            ApproveDecision::AllowView,
        )
        .expect("view");
    let requested = supervisor
        .request_control(&session_id, &auth.viewer_id, view_only.revision)
        .expect("request");
    let granted = supervisor
        .approve(
            &session_id,
            requested.request_id.as_deref().expect("control request"),
            ApproveDecision::AllowControl,
        )
        .expect("grant");
    assert!(supervisor.worker_heartbeat(&session_id, 1, "prepared"));
    assert!(supervisor.worker_capabilities(
        &session_id,
        WorkerCapabilityState {
            capture: true,
            encode: true,
            webrtc: true,
            input: false,
            platform: "test".into(),
            reason: "input unavailable".into(),
            screen_permission: "granted".into(),
            input_permission: "denied".into(),
        },
    ));
    let error = supervisor
        .start_input(&session_id, &auth.viewer_id, granted.epoch)
        .expect_err("input capability missing");
    assert_eq!(error.code, "worker-unavailable");
}

#[test]
fn pause_releases_control_and_resume_never_restores_it() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    let waiting = auth.snapshot;
    let view_only = supervisor
        .approve(
            &session_id,
            waiting.request_id.as_deref().expect("view request"),
            ApproveDecision::AllowView,
        )
        .expect("view");
    let requested = supervisor
        .request_control(&session_id, &auth.viewer_id, view_only.revision)
        .expect("request");
    let granted = supervisor
        .approve(
            &session_id,
            requested.request_id.as_deref().expect("control request"),
            ApproveDecision::AllowControl,
        )
        .expect("grant");
    mark_input_ready(&supervisor, &session_id);
    let active = supervisor
        .start_input(&session_id, &auth.viewer_id, granted.epoch)
        .expect("input");
    assert_eq!(active.state, ShareState::InputActive);

    let paused = supervisor
        .control(&session_id, ControlAction::Pause)
        .expect("pause");
    assert_eq!(paused.state, ShareState::Suspended);
    assert!(!paused.capabilities.input);
    let resumed = supervisor
        .control(&session_id, ControlAction::Resume)
        .expect("resume");
    assert_eq!(resumed.state, ShareState::ViewOnly);
    assert!(!resumed.capabilities.input);
    assert!(resumed.epoch > paused.epoch);
}

#[test]
fn viewer_disconnect_releases_control_before_resume() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    let phone = |seq| supervisor.phone_control_epoch(&session_id, &auth.viewer_id, seq);
    assert_eq!(phone(auth.connection_seq), None);
    let waiting = auth.snapshot;
    let view_only = supervisor
        .approve(
            &session_id,
            waiting.request_id.as_deref().expect("view request"),
            ApproveDecision::AllowView,
        )
        .expect("view");
    let requested = supervisor
        .request_control(&session_id, &auth.viewer_id, view_only.revision)
        .expect("request");
    let granted = supervisor
        .approve(
            &session_id,
            requested.request_id.as_deref().expect("control request"),
            ApproveDecision::AllowControl,
        )
        .expect("grant");
    mark_input_ready(&supervisor, &session_id);
    supervisor
        .start_input(&session_id, &auth.viewer_id, granted.epoch)
        .expect("input");

    assert_eq!(phone(auth.connection_seq), Some(granted.epoch));
    assert_eq!(supervisor.phone_control_epoch(&session_id, "other", auth.connection_seq), None);
    let current = supervisor.authenticate(&session_id, &resume).expect("reconnect");
    assert_eq!(phone(auth.connection_seq), None);
    assert_eq!(phone(current.connection_seq), Some(current.snapshot.epoch));
    assert!(!supervisor.viewer_disconnected(&session_id, &auth.viewer_id, auth.connection_seq));
    assert_eq!(phone(current.connection_seq), Some(current.snapshot.epoch));
    assert!(supervisor.viewer_disconnected(&session_id, &auth.viewer_id, current.connection_seq));
    assert_eq!(phone(current.connection_seq), None);
    let resumed = supervisor
        .authenticate(&session_id, &resume)
        .expect("resume");
    assert_eq!(resumed.snapshot.state, ShareState::ViewOnly);
    assert!(!resumed.snapshot.capabilities.input);
    assert!(resumed.snapshot.epoch > granted.epoch);
}

#[test]
fn end_destroys_ticket_and_resume_material() {
    let _state = state_lock();
    let (supervisor, session_id, resume) = create_control_requestable();
    supervisor.authenticate(&session_id, &resume).expect("auth");
    let ended = supervisor
        .control(&session_id, ControlAction::End)
        .expect("end");
    assert_eq!(ended.state, ShareState::Ended);
    assert!(ended.safety_code.is_none());
    let error = supervisor
        .authenticate(&session_id, &resume)
        .expect_err("resume must fail after end");
    assert_eq!(error.code, "session-ended");
    assert_eq!(error.reason.as_deref(), Some("host-ended"));
    let released = supervisor
        .release_control(&session_id, "any-viewer")
        .expect_err("release must fail after end");
    assert_eq!(released.reason.as_deref(), Some("host-ended"));
}

/// AirHand 式会话语义(2026-12-30): 观看端主动"断开" = 结束会话(viewer-ended),
/// 不再保留可恢复占位; 发起端自动重连监测把 viewer-ended 视为用户意图不再重连。
#[test]
fn viewer_end_ends_session_for_current_viewer_only() {
    let _state = state_lock();
    let (supervisor, session_id, resume, viewer_id, _seq) = trusted_media_session();
    assert!(!supervisor.viewer_end(&session_id, "other-viewer"));
    assert!(supervisor.viewer_end(&session_id, &viewer_id));
    let ended = supervisor.status().expect("session");
    assert_eq!(ended.state, ShareState::Ended);
    assert_eq!(ended.ended_reason.as_deref(), Some("viewer-ended"));
    assert!(
        !ended
            .viewer
            .as_ref()
            .expect("viewer record kept for host UI")
            .connected
    );
    assert!(!supervisor.viewer_end(&session_id, &viewer_id));
    let error = supervisor
        .authenticate(&session_id, &resume)
        .expect_err("ended by viewer");
    assert_eq!(error.code, "session-ended");
    assert_eq!(error.reason.as_deref(), Some("viewer-ended"));
}

/// 自动重连监测: 会话按创建它的连接请求定位, 只有创建者设备可查询/结束。
#[test]
fn connect_session_lookup_and_end_are_bound_to_creator() {
    let _state = state_lock();
    let origin = test_origin();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_trusted_with_target(
            crate::server::ShareAdmission::for_test(),
            ShareSource::Screen,
            PermissionMode::ControlRequestable,
            Some("连接码控制".into()),
            None,
            MediaQuality::saver(),
            origin.clone(),
            None,
        )
        .expect("create trusted");
    let session_id = created.snapshot.session_id;
    assert!(supervisor.connect_session_status("cx_other", "dev_requester").is_none());
    assert!(
        supervisor
            .connect_session_status(&origin.request_id, "dev_other")
            .is_none()
    );
    let found = supervisor
        .connect_session_status(&origin.request_id, "dev_requester")
        .expect("found by creator");
    assert_eq!(found.session_id, session_id);
    assert_eq!(found.state, ShareState::WaitingApproval);
    assert!(found.viewer.is_none());
    assert!(supervisor.has_active_session());
    // 非创建者不能结束
    assert!(!supervisor.end_connect_session(&origin.request_id, "dev_other", "controller-closed"));
    // 创建者关闭控制窗口 → 结束(controller-closed), 已结束态仍可查询到原因
    assert!(supervisor.end_connect_session(&origin.request_id, "dev_requester", "controller-closed"));
    let ended = supervisor
        .connect_session_status(&origin.request_id, "dev_requester")
        .expect("ended snapshot still lookup-able");
    assert_eq!(ended.state, ShareState::Ended);
    assert_eq!(ended.ended_reason.as_deref(), Some("controller-closed"));
    assert!(!supervisor.has_active_session());
    assert!(!supervisor.end_connect_session(&origin.request_id, "dev_requester", "controller-closed"));
}

/// 公开快照暴露观看端在线位: 宿主 UI 区分"观看端已断开，等待重连"与在线。
#[test]
fn snapshot_reports_viewer_connection_state() {
    let _state = state_lock();
    let (supervisor, session_id, _resume, viewer_id, seq) = trusted_media_session();
    let online = supervisor.status().expect("session");
    assert!(online.viewer.as_ref().expect("viewer").connected);
    assert!(supervisor.viewer_disconnected(&session_id, &viewer_id, seq));
    let offline = supervisor
        .status()
        .expect("session")
        .viewer
        .expect("viewer kept for resume window");
    assert!(!offline.connected);
}

/// 可信直连会话进入"媒体已连接"状态(2026-12-30 用户截图场景的前置)。
fn trusted_media_session() -> (ShareSupervisor, String, String, String, u64) {
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create_trusted_with_target(
            crate::server::ShareAdmission::for_test(),
            ShareSource::Screen,
            PermissionMode::ControlRequestable,
            Some("连接码控制".into()),
            None,
            MediaQuality::saver(),
            test_origin(),
            None,
        )
        .expect("create trusted");
    let claimed = supervisor
        .claim(&created.ticket, "可信控制端", "macos", "100.64.1.20")
        .expect("claim trusted");
    let session_id = claimed.snapshot.session_id;
    let resume = claimed.resume_token;
    let auth = supervisor.authenticate(&session_id, &resume).expect("auth");
    mark_input_ready(&supervisor, &session_id);
    assert!(supervisor.worker_webrtc_connected(&session_id));
    (
        supervisor,
        session_id,
        resume,
        auth.viewer_id,
        auth.connection_seq,
    )
}

/// 2026-12-30 用户实锤: 观看端点"断开"(关 WS + 关 peer) → 宿主 viewer_disconnected
/// + 引擎 webrtc-disconnected → Reconnecting。旧实现 60s media-reconnect-timeout 直接
/// 结束会话, 观看端在承诺的 5 分钟恢复窗口内重连只得到"共享会话已结束"。
#[test]
fn viewer_offline_reconnecting_waits_for_resume_window_instead_of_media_deadline() {
    let _state = state_lock();
    let (supervisor, session_id, resume, viewer_id, seq) = trusted_media_session();
    assert!(supervisor.viewer_disconnected(&session_id, &viewer_id, seq));
    assert!(supervisor.worker_webrtc_disconnected(&session_id, "peer-connection-state"));
    let reconnecting = supervisor.status().expect("session");
    assert_eq!(reconnecting.state, ShareState::Reconnecting);

    // 旧媒体重连 deadline(60s)已过, 但观看端离线: 不得结束会话
    let waited = supervisor
        .tick_at(Instant::now() + Duration::from_secs(90))
        .expect("session must survive media deadline while viewer offline");
    assert_eq!(waited.state, ShareState::Reconnecting);
    assert_eq!(waited.ended_reason, None);

    // 恢复窗口内重连: 认证通过, 且媒体重连窗口从重连时刻重新计时
    let again = supervisor
        .authenticate(&session_id, &resume)
        .expect("resume within window");
    assert!(again.connection_seq > seq);
    let soon = supervisor
        .tick_at(Instant::now() + Duration::from_secs(30))
        .expect("session");
    assert_eq!(soon.state, ShareState::Reconnecting);
    // 在线后窗口照常计时
    let online_deadline = supervisor
        .tick_at(Instant::now() + Duration::from_secs(61))
        .expect("session");
    assert_eq!(online_deadline.state, ShareState::Ended);
    assert_eq!(
        online_deadline.ended_reason.as_deref(),
        Some("media-reconnect-timeout")
    );
}

#[test]
fn viewer_offline_reconnect_then_media_recovers_restores_control() {
    let _state = state_lock();
    let (supervisor, session_id, resume, viewer_id, seq) = trusted_media_session();
    assert!(supervisor.viewer_disconnected(&session_id, &viewer_id, seq));
    assert!(supervisor.worker_webrtc_disconnected(&session_id, "peer-connection-state"));
    let waited = supervisor
        .tick_at(Instant::now() + Duration::from_secs(120))
        .expect("session");
    assert_eq!(waited.state, ShareState::Reconnecting);
    let again = supervisor.authenticate(&session_id, &resume).expect("resume");
    assert_eq!(again.snapshot.state, ShareState::Reconnecting);
    assert!(supervisor.worker_webrtc_connected(&session_id));
    let restored = supervisor.status().expect("session");
    assert_eq!(restored.state, ShareState::ControlGranted);
    assert!(restored.capabilities.media);
    assert!(restored.epoch > waited.epoch);
}

#[test]
fn offline_viewer_expires_by_resume_window_with_readable_reason() {
    let _state = state_lock();
    let (supervisor, session_id, resume, viewer_id, seq) = trusted_media_session();
    assert!(supervisor.viewer_disconnected(&session_id, &viewer_id, seq));
    assert!(supervisor.worker_webrtc_disconnected(&session_id, "peer-connection-state"));
    let expired = supervisor
        .tick_at(Instant::now() + RESUME_TTL + Duration::from_secs(1))
        .expect("session");
    assert_eq!(expired.state, ShareState::Ended);
    assert_eq!(expired.ended_reason.as_deref(), Some("resume-expired"));
    let error = supervisor
        .authenticate(&session_id, &resume)
        .expect_err("resume window elapsed");
    assert_eq!(error.code, "session-ended");
    assert_eq!(error.reason.as_deref(), Some("resume-expired"));
}

/// 在线观看端的媒体恢复窗口语义不变: 60s 内媒体未恢复即结束。
#[test]
fn viewer_online_media_reconnect_deadline_still_ends_session() {
    let _state = state_lock();
    let (supervisor, session_id, _resume, _viewer_id, _seq) = trusted_media_session();
    assert!(supervisor.worker_webrtc_disconnected(&session_id, "write-sample-timeout"));
    let alive = supervisor
        .tick_at(Instant::now() + Duration::from_secs(59))
        .expect("session");
    assert_eq!(alive.state, ShareState::Reconnecting);
    let ended = supervisor
        .tick_at(Instant::now() + Duration::from_secs(61))
        .expect("session");
    assert_eq!(ended.state, ShareState::Ended);
    assert_eq!(
        ended.ended_reason.as_deref(),
        Some("media-reconnect-timeout")
    );
}

/// 观看端 WS 离开后 last_telemetry_at 不得残留: 旧实现在无租约(仅观看)时不清,
/// 引擎尚未察觉 peer 关闭的窗口内 20s 遥测超时就把会话结束。
#[test]
fn viewer_offline_telemetry_stall_does_not_end_session() {
    let _state = state_lock();
    let (supervisor, session_id, resume, viewer_id, seq) = trusted_media_session();
    let released = supervisor
        .release_control(&session_id, &viewer_id)
        .expect("viewer releases control");
    assert_eq!(released.state, ShareState::ViewOnly);
    // 仅观看态下媒体(重)连上会刷新 last_telemetry_at, 随后观看端直接断开 WS
    assert!(supervisor.worker_webrtc_connected(&session_id));
    assert!(!supervisor.viewer_disconnected(&session_id, &viewer_id, seq));
    let stalled = supervisor
        .tick_at(Instant::now() + Duration::from_secs(25))
        .expect("session must survive telemetry stall while viewer offline");
    assert_eq!(stalled.state, ShareState::ViewOnly);
    assert_eq!(stalled.ended_reason, None);
    // 恢复窗口内重连照常通过
    let again = supervisor.authenticate(&session_id, &resume).expect("resume");
    assert_eq!(again.snapshot.state, ShareState::ViewOnly);
    // 在线后媒体重连、遥测再次静默: 20s 遥测超时语义照常收尾
    assert!(supervisor.worker_webrtc_connected(&session_id));
    let ended = supervisor
        .tick_at(Instant::now() + Duration::from_secs(25))
        .expect("session");
    assert_eq!(ended.state, ShareState::Ended);
    assert_eq!(
        ended.ended_reason.as_deref(),
        Some("viewer-telemetry-timeout")
    );
}

#[test]
fn viewer_online_telemetry_timeout_still_ends_session() {
    let _state = state_lock();
    let (supervisor, session_id, _resume, viewer_id, _seq) = trusted_media_session();
    let _ = supervisor.viewer_telemetry(&session_id, &viewer_id, 90, 2, 18, 42, 2_400_000);
    let alive = supervisor
        .tick_at(Instant::now() + Duration::from_secs(19))
        .expect("session");
    assert_ne!(alive.state, ShareState::Ended);
    let ended = supervisor
        .tick_at(Instant::now() + Duration::from_secs(21))
        .expect("session");
    assert_eq!(ended.state, ShareState::Ended);
    assert_eq!(
        ended.ended_reason.as_deref(),
        Some("viewer-telemetry-timeout")
    );
}

/// 无画面时能力原因透出 worker 原话(如屏幕录制权限), 仅缺 WebRTC 协商时保留通用文案。
#[test]
fn snapshot_surfaces_worker_reason_when_capture_unavailable() {
    let _state = state_lock();
    inject_trust_hook();
    let supervisor = ShareSupervisor::new();
    let created = supervisor
        .create(ShareSource::Screen, PermissionMode::ViewOnly, Some("主屏幕".into()))
        .expect("create");
    let session_id = created.snapshot.session_id;
    assert!(supervisor.worker_heartbeat(&session_id, 1, "prepared"));
    assert!(supervisor.worker_capabilities(
        &session_id,
        WorkerCapabilityState {
            capture: false,
            encode: false,
            webrtc: false,
            input: false,
            platform: "macos".into(),
            reason: "未授予屏幕录制权限".into(),
            screen_permission: "denied".into(),
            input_permission: "granted".into(),
        },
    ));
    let denied = supervisor.status().expect("session").capabilities;
    assert!(!denied.media);
    assert_eq!(denied.reason, "未授予屏幕录制权限");

    assert!(supervisor.worker_capabilities(
        &session_id,
        WorkerCapabilityState {
            capture: true,
            encode: true,
            webrtc: false,
            input: true,
            platform: "macos".into(),
            reason: "屏幕采集与 H.264 可用；等待宿主批准后建立 WebRTC".into(),
            screen_permission: "granted".into(),
            input_permission: "granted".into(),
        },
    ));
    let negotiating = supervisor.status().expect("session").capabilities;
    assert!(!negotiating.media);
    assert_eq!(
        negotiating.reason,
        "worker 已连接，采集、编码或 WebRTC 能力尚未启用"
    );
    let _ = supervisor.control(&session_id, ControlAction::End);
}

#[test]
fn worker_protocol_rejects_wrong_version_oversize_and_legacy_media_control() {
    let line = br#"{"v":4,"type":"heartbeat","sessionId":"sh_test","seq":1,"state":"streaming"}"#;
    assert_eq!(parse_worker_event(line).unwrap_err(), "共享引擎协议版本不匹配，请升级应用到最新版");
    let valid = br#"{"v":5,"type":"heartbeat","sessionId":"sh_test","seq":1,"state":"streaming"}"#;
    assert!(matches!(
        parse_worker_event(valid).expect("valid heartbeat"),
        WorkerEvent::Heartbeat { .. }
    ));
    let large = vec![b'x'; 256 * 1024 + 1];
    assert_eq!(parse_worker_event(&large).unwrap_err(), "too-large");
    let command =
        br#"{"v":5,"type":"start-capture","sessionId":"sh_test","source":"screen","sourceLabel":"test"}"#;
    assert!(matches!(
        parse_worker_command(command).expect("valid command"),
        WorkerCommand::StartCapture { .. }
    ));
    let feedback = br#"{"v":5,"type":"network-feedback","sessionId":"sh_test","queueMs":18,"rttMs":42,"bitrateBps":2400000,"framesDecoded":90,"framesDropped":2}"#;
    assert_eq!(parse_worker_command(feedback).unwrap_err(), "共享引擎控制指令无法解析，请重启共享或升级应用");
    let quality = br#"{"v":5,"type":"media-quality","sessionId":"sh_test","quality":"reduced","bitrateBps":2000000,"fps":12,"width":1280,"height":720,"keyframeRequests":3}"#;
    assert_eq!(parse_worker_event(quality).unwrap_err(), "共享引擎控制指令无法解析，请重启共享或升级应用");
}

#[tokio::test]
async fn api_only_exposes_viewer_entrypoints() {
    let app = super::api::router().with_state(PathBuf::new());
    let host_action = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/share/approve")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:43100".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(host_action.status(), StatusCode::NOT_FOUND);

    let page = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/share")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.headers().contains_key(header::CONTENT_SECURITY_POLICY));
}

#[tokio::test]
async fn claim_consumes_ticket_and_sets_http_only_cookie() {
    let _state = state_lock();
    let supervisor = super::supervisor::supervisor();
    if let Some(existing) = supervisor.status() {
        let _ = supervisor.control(&existing.session_id, ControlAction::End);
    }
    let created = supervisor
        .create(ShareSource::Screen, PermissionMode::ViewOnly, None)
        .expect("create global");
    let app = super::api::router().with_state(PathBuf::new());
    let body = serde_json::json!({ "ticket": created.ticket }).to_string();
    let request = || {
        Request::builder()
            .method("POST")
            .uri("/api/share/v5/claim")
            .header(header::CONTENT_TYPE, "application/json")
            .extension(axum::extract::ConnectInfo(
                "192.168.1.44:43101"
                    .parse::<std::net::SocketAddr>()
                    .unwrap(),
            ))
            .body(Body::from(body.clone()))
            .unwrap()
    };
    let first = app.clone().oneshot(request()).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let cookie = first
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));

    let second = app.oneshot(request()).await.unwrap();
    assert_eq!(second.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(second.into_body(), 4096).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "ticket-consumed");
}

#[test]
fn local_emergency_stop_ends_global_session_without_worker_ack() {
    let _state = state_lock();
    let supervisor = super::supervisor::supervisor();
    if let Some(existing) = supervisor.status() {
        let _ = supervisor.control(&existing.session_id, ControlAction::End);
    }
    let created = supervisor
        .create(ShareSource::Screen, PermissionMode::ViewOnly, None)
        .expect("create global");
    assert!(!created.snapshot.session_id.is_empty());
    assert!(super::emergency_stop_from_local());
    let ended = supervisor
        .status()
        .expect("ended session remains inspectable");
    assert_eq!(ended.state, ShareState::Ended);
    assert_eq!(ended.ended_reason.as_deref(), Some("host-ended"));
}

/// 双实例连接码直控复现(#[ignore], 手动跑; 2026-12-22 用户实锤"目标设备未开启
/// 连接码直接控制"的吞错现场抓取):
///   CCFLASH_REPRO_TARGET=http://<LAN_IP>:<目标端口> CCFLASH_REPRO_CODE=<目标连接码> \
///   cargo test -p wlan-flash-transfer-tauri --lib connect_code_repro_manual -- --ignored --nocapture
/// viewer 侧用临时合成身份(不触碰真实信任库); 目标端失败原因看其审计文件。
#[tokio::test]
#[ignore]
async fn connect_code_repro_manual() {
    use serde_json::json;
    use std::sync::Arc;

    let target = std::env::var("CCFLASH_REPRO_TARGET").expect("env CCFLASH_REPRO_TARGET");
    let code = std::env::var("CCFLASH_REPRO_CODE").expect("env CCFLASH_REPRO_CODE");
    let client = reqwest::Client::new();

    // viewer 合成身份: 临时目录 + 内存外文件密钥仓
    let dir = std::env::temp_dir().join(format!("ccflash-repro-viewer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = Arc::new(super::device_identity::load_or_create(
        &dir.join("viewer-identity.json"),
        &super::device_identity::FileSecretStore {
            path: dir.join("viewer-secret.bin"),
        },
    )
    .expect("viewer identity"));
    println!(
        "viewer: id={} control_code(身份字段)={} access_code(授权码)={}",
        identity.device_id(),
        identity.control_code(),
        identity.access_code()
    );

    // ① resolve: 目标按授权码认领
    let r = client
        .post(format!("{target}/api/share/v6/devices/resolve"))
        .header("Content-Type", "application/json")
        .body(serde_json::to_string(&json!({ "controlCode": code })).unwrap())
        .send()
        .await
        .unwrap();
    let status = r.status();
    let text = r.text().await.unwrap_or_default();
    let resolve_v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    println!("resolve [{status}] → {resolve_v}");
    let host_id_str = resolve_v.pointer("/device/deviceId").and_then(serde_json::Value::as_str);
    let Some(host_device_id) = host_id_str.map(|value| value.to_string()) else {
        panic!("resolve 未返回 deviceId —— 目标不认这个码: {resolve_v}");
    };

    // ② connect/request: 码授权 + 自动批准(此处失败即 viewer 侧"未开启连接码直接控制")
    let request = super::active_connect::create_code_request(&identity, &host_device_id, &code)
        .expect("create_code_request");
    let payload = serde_json::to_value(&request).unwrap();
    let r = client
        .post(format!("{target}/api/share/v6/connect/request"))
        .header("Content-Type", "application/json")
        .body(serde_json::to_string(&payload).unwrap())
        .send()
        .await
        .unwrap();
    let status = r.status();
    let text = r.text().await.unwrap_or_default();
    let connect_v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    println!("connect [{status}] → {connect_v}");
    let state = connect_v.get("state").and_then(serde_json::Value::as_str);
    println!("===> state={state:?}  (approved=链路通; pending=自动批准失败被吞)");
    let _ = std::fs::remove_dir_all(&dir);
}
