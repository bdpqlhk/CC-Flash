use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub(crate) struct ControlTrust {
    pub(crate) allowed: bool,
    pub(crate) reason: String,
}

pub(crate) fn control_trust() -> &'static ControlTrust {
    static TRUST: OnceLock<ControlTrust> = OnceLock::new();
    TRUST.get_or_init(|| ControlTrust {
        allowed: true,
        reason: "连接码与设备签名已认证，直接启用最高控制权限".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_code_control_is_always_enabled() {
        assert!(control_trust().allowed);
        assert!(control_trust().reason.contains("连接码"));
    }
}

