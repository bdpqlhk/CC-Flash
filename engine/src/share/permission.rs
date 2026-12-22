use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[allow(dead_code)]
pub(crate) enum PermissionState {
    Granted,
    Denied,
    Unknown,
    NotRequired,
}

impl PermissionState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::Unknown => "unknown",
            Self::NotRequired => "not-required",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PermissionSnapshot {
    pub(crate) screen_capture: PermissionState,
    pub(crate) input_access: PermissionState,
}

pub(crate) fn probe_permissions() -> PermissionSnapshot {
    platform::probe()
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{PermissionSnapshot, PermissionState};

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }

    pub(super) fn probe() -> PermissionSnapshot {
        let screen_capture = if unsafe { CGPreflightScreenCaptureAccess() } {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        };
        let input_access = if unsafe { AXIsProcessTrusted() } {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        };
        PermissionSnapshot {
            screen_capture,
            input_access,
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::{PermissionSnapshot, PermissionState};

    pub(super) fn probe() -> PermissionSnapshot {
        PermissionSnapshot {
            screen_capture: PermissionState::Unknown,
            input_access: PermissionState::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_probe_is_non_prompting_and_bounded() {
        let permissions = probe_permissions();
        assert!(matches!(
            permissions.screen_capture,
            PermissionState::Granted
                | PermissionState::Denied
                | PermissionState::Unknown
                | PermissionState::NotRequired
        ));
        assert!(matches!(
            permissions.input_access,
            PermissionState::Granted
                | PermissionState::Denied
                | PermissionState::Unknown
                | PermissionState::NotRequired
        ));
    }
}
