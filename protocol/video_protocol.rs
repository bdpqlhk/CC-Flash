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
/// 单帧上限(1080p 关键帧约数百 KiB, 余量防畸形流)。
pub(crate) const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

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
    Init {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        label: String,
        #[serde(rename = "iceServers", default)]
        ice_servers: Vec<IceServerSpecJson>,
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
