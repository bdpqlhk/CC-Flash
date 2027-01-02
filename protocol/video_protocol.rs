//! 手机投屏视频桥线协议(主进程 ↔ 引擎 --video-host, 单一事实来源)。
//!
//! 通道划分(健壮性核心设计):
//! - 控制面: stdio JSON 行(低频, 本文件的消息枚举) —— 与 share-host 桥同模式
//! - 数据面: 127.0.0.1 动态端口 TCP 单向帧流(高频大块, 帧头见 FRAME_HEADER_LEN)
//!   引擎监听, 端口经 Ready 事件告知主进程; 读写分离互不阻塞, TCP 自带背压。
//!
//! 健壮性约定:
//! - v 字段 = VIDEO_PROTOCOL_VERSION, 两侧不符即报 Error 并退出(禁带病运行)
//! - 单帧超过 MAX_FRAME_BYTES 直接拒绝(防畸形流撑爆内存)
//! - 引擎 EOF/stdout 关闭 = 桥失效, 主进程按 Disconnected 处理(既有会话状态机)

use serde::{Deserialize, Serialize};

pub(crate) const VIDEO_PROTOCOL_VERSION: u8 = 1;

/// TCP 帧头: [u32 LE total_len][u8 kind][u64 LE duration_us]。
pub(crate) const FRAME_HEADER_LEN: usize = 4 + 1 + 8;
/// 帧类别: H.264 AnnexB 视频帧。
pub(crate) const FRAME_KIND_VIDEO: u8 = 1;
/// 帧类别: 保活空帧(2026-12-26)。采集静默(锁屏/卡顿/USB 抖动)时主进程每 ≤1s
/// 发一帧, 让引擎 10s 读超时只负责"对端真死"检测, 不再把健康空闲会话误杀
/// (12-25 P2-1 加超时后实测回归: 静默 ≥10s 即"画面通道已断开")。
pub(crate) const FRAME_KIND_PING: u8 = 2;
/// 单帧上限。采集侧四源(scrcpy/airplay/iphone/harmony)的原始帧上限均为 16MB ——
/// 此上限必须 ≥ 采集上限+帧头, 否则超限关键帧在帧写线程被静默丢弃且不触发
/// waiting_keyframe, IDR 持续超限时画面永久冻结无报错(2027-01-01 深检 P1)。
pub(crate) const MAX_FRAME_BYTES: usize = 17 * 1024 * 1024;
/// 帧通道鉴权 token 长度(128bit 随机, ASCII 十六进制)。
pub(crate) const FRAME_TOKEN_LEN: usize = 32;

/// viewer 提供的 ICE 服务器(局域网模式为空 = 直连)。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct IceServerSpecJson {
    #[serde(default)]
    pub(crate) urls: Vec<String>,
    #[serde(default)]
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) credential: String,
}

/// 主进程 → 引擎(stdin)。
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub(crate) enum VideoCommand {
    /// 建本地 viewer 的 PeerConnection; 引擎随后回 Ready(帧端口) + Offer。
    /// frameToken = 帧通道鉴权(2026-12-24 深检拍板 B): TCP 唯一 accept 的连接首包
    /// 必须等于此 token 才进入帧循环。token 经 stdin 管道下发(ps/环境不可读),
    /// 挡住本机进程向 127.0.0.1 动态端口注入伪帧或抢占 accept。
    /// 并入 Init 而非独立命令: serde 默认忽略未知字段, 旧引擎收到带 token 的 Init
    /// 不报错(无鉴权=旧行为), 新旧主程序/引擎双向兼容, 也少一条 stdin 命令。
    Init {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        label: String,
        #[serde(rename = "iceServers", default)]
        ice_servers: Vec<IceServerSpecJson>,
        #[serde(rename = "frameToken", default)]
        frame_token: Option<String>,
    },
    Answer {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        sdp: String,
    },
    /// 建远端 viewer(桌面共享控制端)的第二 PeerConnection, 帧经引擎内扇出。
    RemoteInit {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        #[serde(rename = "iceServers", default)]
        ice_servers: Vec<IceServerSpecJson>,
    },
    RemoteAnswer {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        sdp: String,
    },
    RemoteStop {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    /// 优雅退出(释放 PeerConnection 与 runtime)。
    Stop { v: u8 },
}

/// 引擎 → 主进程(stdout)。
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub(crate) enum VideoEventMsg {
    /// TCP 帧通道端口(Init 应答的第一事件)。
    Ready { v: u8, port: u16 },
    Offer {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        sdp: String,
    },
    RemoteOffer {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        sdp: String,
    },
    /// peer: "local" | "remote"。
    Connected {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        peer: String,
    },
    Disconnected {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        peer: String,
        reason: String,
    },
    /// 自适应码控反馈(500ms 汇总)。
    Feedback {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        flowing: bool,
        #[serde(rename = "framesSent")]
        frames_sent: u64,
        #[serde(rename = "bytesSent")]
        bytes_sent: u64,
        #[serde(rename = "queueDrops")]
        queue_drops: u64,
        #[serde(rename = "writeErrors")]
        write_errors: u64,
        #[serde(rename = "queueWaitUs")]
        queue_wait_us: u64,
        #[serde(rename = "sendTimeUs")]
        send_time_us: u64,
    },
    Error {
        v: u8,
        message: String,
    },
    /// 引擎退出前的最后事件(便于主进程区分主动停止与异常)。
    Exiting { v: u8, reason: String },
}

/// stdout 控制行长度上限(与 worker_protocol 同口径)。
/// 控制行上限(深检 P2-51): 与 worker 侧 MAX_WORKER_LINE 统一 256KB, 覆盖主进程
/// 128KB SDP 上限 + JSON 信封, 避免合法大 SDP 触发整桥退出。
pub(crate) const MAX_VIDEO_LINE: usize = 256 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    /// Init 帧通道 token 线格式锁定: frameToken 字段 kebab 命名, 且旧格式
    /// (不带 frameToken 的 Init, 来自旧主程序)必须原样解析成功 —— 双向兼容。
    #[test]
    fn init_carries_frame_token_and_stays_backward_compatible() {
        let command = VideoCommand::Init {
            v: VIDEO_PROTOCOL_VERSION,
            session_id: "s".into(),
            label: "l".into(),
            ice_servers: vec![],
            frame_token: Some("a".repeat(FRAME_TOKEN_LEN)),
        };
        let text = String::from_utf8(serde_json::to_vec(&command).unwrap()).unwrap();
        assert!(text.contains(r#""type":"init""#), "wire tag drift: {text}");
        assert!(text.contains(r#""frameToken""#), "frameToken field drift: {text}");
        let back: VideoCommand = serde_json::from_slice(text.as_bytes()).unwrap();
        match back {
            VideoCommand::Init { frame_token, .. } => {
                assert_eq!(frame_token.as_deref(), Some("a".repeat(FRAME_TOKEN_LEN).as_str()));
            }
            other => panic!("roundtrip mismatch: {other:?}"),
        }
        // 旧主程序(无 frameToken 字段)的 Init 不得解析失败
        let legacy = r#"{"type":"init","v":1,"sessionId":"s","label":"l"}"#;
        let back: VideoCommand = serde_json::from_str(legacy).unwrap();
        match back {
            VideoCommand::Init { frame_token, .. } => assert!(frame_token.is_none()),
            other => panic!("legacy parse mismatch: {other:?}"),
        }
    }
}
