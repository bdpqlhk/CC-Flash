#[cfg(feature = "share-input")]
use super::input_gate::InputEvent;
use crate::protocol::model::WorkerCapabilityState;
use super::permission::{probe_permissions, PermissionState};
use std::time::Duration;

#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub(crate) enum PlatformError {
    Unsupported,
    PermissionRequired,
    TemporarilyUnavailable,
}

pub(crate) trait PlatformAdapter {
    fn probe(&mut self) -> WorkerCapabilityState;

    fn start_capture(
        &mut self,
        _source: &str,
        _label: &str,
        _target: Option<&str>,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn stop_capture(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn enable_input(&mut self, _epoch: u64) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn release_all(&mut self, _reason: &str) -> Result<(), PlatformError> {
        Ok(())
    }

    #[cfg(feature = "share-input")]
    fn apply_input(&mut self, _event: &InputEvent) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported)
    }

    fn poll_frame(&mut self, _timeout: Duration) -> Result<Option<CapturedFrame>, PlatformError> {
        Ok(None)
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct CapturedFrame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) timestamp: Duration,
    pub(crate) raw: Vec<u8>,
}

#[allow(dead_code)]
pub(crate) struct UnsupportedAdapter;

impl PlatformAdapter for UnsupportedAdapter {
    fn probe(&mut self) -> WorkerCapabilityState {
        let permissions = probe_permissions();
        let permission_reason = match (permissions.screen_capture, permissions.input_access) {
            (PermissionState::Denied, PermissionState::Denied) => {
                "缺少屏幕录制与输入辅助权限；平台适配器未链接"
            }
            (PermissionState::Denied, _) => "缺少屏幕录制权限；平台媒体适配器未链接",
            (_, PermissionState::Denied) => "缺少输入辅助权限；平台输入适配器未链接",
            _ => "系统权限已预检；平台媒体与输入适配器未链接",
        };
        WorkerCapabilityState {
            capture: false,
            encode: false,
            webrtc: false,
            input: false,
            platform: std::env::consts::OS.to_string(),
            reason: permission_reason.into(),
            screen_permission: permissions.screen_capture.as_str().into(),
            input_permission: permissions.input_access.as_str().into(),
        }
    }
}

pub(crate) fn default_adapter() -> Box<dyn PlatformAdapter> {
    #[cfg(feature = "share-capture")]
    {
        Box::new(super::capture::XcapCaptureAdapter::default())
    }
    #[cfg(not(feature = "share-capture"))]
    {
        Box::new(UnsupportedAdapter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_adapter_never_reports_fake_capabilities() {
        let mut adapter = UnsupportedAdapter;
        let capabilities = adapter.probe();
        assert!(!capabilities.capture);
        assert!(!capabilities.encode);
        assert!(!capabilities.webrtc);
        assert!(!capabilities.input);
        assert_eq!(
            adapter.start_capture("screen", "test", None),
            Err(PlatformError::Unsupported)
        );
        assert_eq!(adapter.enable_input(1), Err(PlatformError::Unsupported));
        #[cfg(feature = "share-input")]
        assert_eq!(
            adapter.apply_input(&InputEvent::ReleaseAll),
            Err(PlatformError::Unsupported)
        );
    }
}
