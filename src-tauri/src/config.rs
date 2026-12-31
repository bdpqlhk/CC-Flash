//! 可调参数集中管理。
//! 与前端 src/config.js 存在约定关系的项, 注释中以 [同步: config.js xxx] 标注, 两端需一起改。

// ---- 应用 ---- //
/// 应用显示名(托盘 tooltip / 系统通知标题)
pub const APP_NAME: &str = "CC Flash";
/// 应用版本号。唯一来源是 Cargo.toml 的 [package] version:
/// tauri.conf.json 已省略 version 字段(构建时自动回退读 Cargo.toml),
/// 这里编译期取同值, 随 /api/info 下发给前端展示。
/// 四段版本(tag vX.Y.Z.W)由 CI/发布脚本通过 CCFLASH_BUILD_VERSION 注入;
/// 本地 cargo build 没有该变量时回退 Cargo.toml 的三段 semver。
pub const APP_VERSION: &str = match option_env!("CCFLASH_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

// ---- 建议前端轮询间隔(ms) [同步: config.js POLL_*] ---- //
/// 仅作下发值: 前端以 /api/info 到达后的服务端值为准, config.js 里是启动兜底
pub const POLL_CHAT_MS: u64 = 3000;
pub const POLL_FILES_MS: u64 = 5000;
pub const POLL_STATUS_MS: u64 = 2500;
pub const POLL_LOGS_MS: u64 = 2000;

// ---- 服务端口 ---- //
/// 默认端口 [同步: config.js DEFAULT_PORT]
pub const DEFAULT_PORT: u16 = 1688;
/// 首选端口被占用时向后顺延探测个数
pub const PORT_PROBE_EXTRA: u16 = 20;
/// 兜底扫描范围上界(不含), 即 DEFAULT_PORT..PORT_RANGE_END
pub const PORT_RANGE_END: u16 = 1708;

// ---- 自动网段发现(本机 /16 全量扫描) ---- //
/// 自动网段扫描(本机 /16 + 历史设备 /24)每批主机数: 避免一个循环突发数万 UDP 包
pub const DISCOVERY_SCAN_BATCH_HOSTS: usize = 200;
/// 自动网段扫描批次间隔(ms): 给对端/交换机留出处理窗口, 同时不拖慢发现
pub const DISCOVERY_SCAN_BATCH_PAUSE_MS: u64 = 100;
/// 自动全量扫描的合计地址上限(约两段 /16): 多网卡时避免一次扫满多个 /16
pub const DISCOVERY_SCAN_TOTAL_MAX_HOSTS: u64 = 131_068;

// ---- 聊天 ---- //
/// 服务端保留的聊天条数
pub const CHAT_MAX: usize = 200;
/// 昵称长度上限 [同步: config.js NICK_MAX] —— 随 /api/info 下发, 前端运行时以服务端为准
pub const NICK_MAX_CHARS: usize = 20;
/// 单条消息长度上限 [同步: config.js MSG_MAX] —— 随 /api/info 下发, 前端运行时以服务端为准。
/// 超过上限直接 400, 不再静默截断(用户必须知道尾部没有发送出去)。
pub const MSG_MAX_CHARS: usize = 200_000;
/// 聊天历史总字符预算: 保留 200 条的条数上限之外再限总量, 防止 200 条 × 20 万字
/// (≈数千万字符)把内存、历史落盘和全量拉取撑爆; 超限从最旧的开始淘汰。
/// 注意: 单条 20 万字时, 200 万预算实际只保留约 10 条满长消息(按最旧淘汰)。
pub const CHAT_TOTAL_MAX_CHARS: usize = 2_000_000;
/// 服务日志中聊天内容预览截断长度
pub const CHAT_PREVIEW_CHARS: usize = 40;
/// 未填昵称时的默认昵称 [同步: config.js DEFAULT_NICK] —— 随 /api/info 下发, 前端运行时以服务端为准
pub const DEFAULT_NICK: &str = "匿名用户";

// ---- 日志 ---- //
/// 服务日志环形队列上限(结构化条目后单条含时间戳/级别/位置, 上限相应提高保详细度)
pub const REQ_LOG_MAX: usize = 2000;
/// 单条日志行硬截断: hyper 允许数百 KB 的 URL, 不截断可被超长路径灌爆内存(1000 条 × 数百 KB)
pub const LOG_LINE_MAX: usize = 400;
/// 高频轮询端点(不写请求日志)。与前端 config.js 的 POLL_* 轮询路径一一对应,
/// 前端新增/更名轮询接口时必须同步此清单, 否则服务日志会被轮询刷屏。
pub const NOISY_GET_PATHS: &[&str] = &[
    "/api/chat",
    "/api/info",
    "/api/files",
    "/api/control/logs",
    "/api/upload_progress",
    "/api/devices",
    // 剪贴板同步开启后约 1.5s 兜底拉取一次(WS 断线时靠它), 不进日志环
    "/api/clipboard",
    "/api/upload_status",
];

// ---- 传输 ---- //
/// 下载流式读取缓冲
pub const CHUNK_HINT: usize = 1024 * 1024;
/// 断点续传临时文件后缀(隐藏于列表; 服务启动时清理过期残留)。
/// v1.1.8 起上传为单请求整文件直传、不再产生新断点; 该后缀仅服务 v1.1.5-1.1.7
/// 旧版遗留 .ccpart 的查询(upload_progress)与清理(7 天 TTL / upload_cancel)。
/// 清理范围说明: 仅覆盖带 16hex 会话指纹段的现行形态; ≤v1.1.7 的裸 `<name>.ccpart`
/// 旧形态不在自动清理范围(同名 .ccpart.meta 不存在, 无法安全判定), 残留可手动删除。
pub const UPLOAD_PART_SUFFIX: &str = ".ccpart";
/// 断点旁路元数据(会话 id)后缀, 与 .ccpart 一同视为内部产物
pub const UPLOAD_PART_META_SUFFIX: &str = ".ccpart.meta";
/// 上传相对路径的最大段数(与文件列表递归深度上限一致, 超深目录列表不可见)
pub const UPLOAD_MAX_DEPTH: usize = 8;
/// 流式落盘每 N 字节复查一次磁盘剩余, 剩余不足 N 即中止。
/// 声明 size 的预检只挡得住诚实客户端 —— size=0(无法预检)与谎报 size 的
/// 请求体(HTTP 分块传输可无上限)全靠它兜底, 防灌满共享盘
pub const UPLOAD_FREE_CHECK_BYTES: u64 = 64 * 1024 * 1024;
/// 上传请求体空闲超时(秒): 半开连接(信号黑洞/锁屏切换无 RST)会让读循环永久悬挂 ——
/// 同时限定半截文件以最终名可见/可下载的窗口(v1.1.8 整文件直传的固有暴露面,
/// v1.1.7 的该兜底曾随回滚丢失, 此处恢复)
pub const UPLOAD_IDLE_TIMEOUT_SECS: u64 = 120;
/// 单次上传总时长上限(秒): 空闲超时只挡"卡住", 挡不住"每 119s 滴一个字节"的慢速
/// 滴流(一条连接可占满数天还持续写盘)。
pub const UPLOAD_MAX_DURATION_SECS: u64 = 6 * 3600;
/// 磁盘安全余量: 上传预检与周期复查都要求"可用空间 ≥ 文件大小 + 余量",
/// 避免一次合法上传把系统盘写到只剩几十 MB 导致整机异常
pub const UPLOAD_FREE_RESERVE_BYTES: u64 = 256 * 1024 * 1024;
/// /api/files 单次最多返回的文件条目数(超大目录不再无界遍历/序列化)
pub const FILES_LIST_MAX: usize = 5000;
/// 分享票据猜码防护: 同一来源连续无效票据达到该次数后暂停受理
pub const TICKET_FAIL_FREE: u32 = 20;
/// 票据猜码暂停时长(秒)
pub const TICKET_FAIL_WINDOW_SECS: u64 = 600;
/// 断点保留期(秒): 启动清理只删超过该期限的残留 .ccpart。
/// 立即全清会毁掉"进程/系统重启后续传"(Android 退后台被杀、电脑重启后
/// 重选同一文件本可靠会话指纹命中服务端断点继续)
pub const UPLOAD_PART_TTL_SECS: u64 = 7 * 24 * 3600;

// ---- 共享目录 ---- //
/// 默认共享目录名(家目录下)
// 共享目录是数据路径(兼容既有用户的 ~/CC-Flash 文件), 品牌改名不动它
pub const SHARE_DIR_NAME: &str = "CC-Flash";
/// 品牌更名前的旧目录名(启动时自动迁移)
pub const SHARE_DIR_NAME_LEGACY: &str = "Wlan-Flash-Transfer";
/// 共享目录选择持久化文件(家目录隐藏文件, 内容为一行路径)
pub const SHARE_PREF_FILE: &str = ".ccflash-share";
/// 端口偏好持久化文件(与目录偏好同目录): 跨进程重启回放, 兑现"重启后地址不漂移"
pub const PORT_PREF_FILE: &str = ".ccflash-port";
/// 访问码持久化文件(内容为码值; 文件存在即开启): 静默失效比没有保护更危险 ——
/// 用户开了访问码, 重启后若保护自动消失, 局域网在无感知下裸奔
pub const PIN_PREF_FILE: &str = ".ccflash-pin";
/// 访问码是否开启的独立标记(与码值分开持久化): 仅凭码值文件无法区分
/// “从未开启”和“文件暂时不可读/丢失”，后者必须 fail-closed 重新生成令牌
pub const PIN_ENABLED_PREF_FILE: &str = ".ccflash-pin-enabled";

/// 发现协议版本(2026-12-04, 审计 P2-5): announce/probe/bye 携带 `v` 字段,
/// /api/receiver-check 同步下发。旧版本(≤1.3.1.4)不带 v, 按 0 兼容放行;
/// 对端 v 大于本端时前端提示先升级。修改本值时同步 config.js PROTO_VERSION。
pub const PROTO_VERSION: u32 = 1;

// ---- 并发与资源闸值(2026-12-04 审查 P2-8 收敛; 运行时只读) ----
// 修改只影响新编译的服务端; 前端无对应项, 不需要 config.js 同步。
pub const WS_PERMITS: usize = 64; // WS 连接数上限
pub const UPLOAD_PERMITS: usize = 16; // 上传并发(每在途上传 2 个 fd)
pub const DOWNLOAD_PERMITS: usize = 32; // 下载并发(每条固定 CHUNK_HINT 缓冲)
pub const FILES_PERMITS: usize = 2; // 目录列表遍历并发(spawn_blocking)
pub const UPLOAD_META_PERMITS: usize = 8; // 断点查询/取消并发
/// 聊天读取并发闸(遍1缓办收口): 历史 200 万字符级, 一次 GET 构造数 MB JSON,
/// 不限制时局域网并发拉到 GB 级(panic=abort 直接终止进程)。值沿用原实现
/// 借用的 BODY_GATE_GLOBAL —— 独立命名后各域闸值不再跨域借用。
pub const CHAT_READ_PERMITS: usize = 32;
/// 聊天写入并发闸: 值沿用原实现借用的 UPLOAD_META_PERMITS。
pub const CHAT_WRITE_PERMITS: usize = 8;
pub const CONN_GLOBAL_MAX: usize = 128; // 全局连接数上限
pub const BODY_GATE_GLOBAL: usize = 32; // body 缓冲全局许可
pub const BODY_PEER_MAX: u32 = 4; // 单来源 body 许可
pub const UPLOADERS_CAP: usize = 10_000; // 上传者映射容量(触顶按插入序淘汰)
pub const PEER_BINDINGS_CAP: usize = 512; // TOFU 绑定表容量
pub const PROBE_TABLE_CAP: usize = 256; // 探测回复节流表容量
pub const LOG_RATE_CAP: usize = 1024; // 审计日志准入表容量
pub const WARN_LOG_RESERVE: usize = 200; // 日志环 warn(安全事件)预留区
pub const ERR_LOG_RESERVE: usize = 200; // 日志环 err(失败事件)预留区: 4xx/5xx 请求日志与引擎报错进此环, 刷满不挤掉 warn 安全事件
