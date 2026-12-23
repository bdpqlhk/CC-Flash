//! ccflash-engine: CC Flash 能力包引擎(独立进程, 按需下载)。
//!
//! 与主程序唯一的交互面是 stdio JSON 行协议(仓库根 protocol/, 两侧 #[path] 共享)。
//! 本二进制不含 GUI/HTTP 服务: 只承载桌面共享的重型能力
//! (屏幕采集 → H.264 编码 → WebRTC 推流 + 输入注入)。

fn main() {
    let mut args = std::env::args_os();
    let executable = args.next().unwrap_or_default();
    let mut args = args.peekable();
    let explicit = args.peek().is_some_and(|arg| arg == "--harmony-bridge");
    if explicit || ccflash_engine::protocol::is_harmony_bridge(executable.as_ref()) {
        if explicit {
            args.next();
        }
        let quality = args.next().and_then(|v| v.to_str()?.parse().ok()).unwrap_or(0);
        let directory = args.next().unwrap_or_default();
        if let Err(error) = ccflash_engine::harmony_bridge::run(quality, &directory.to_string_lossy()) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    // 手机投屏视频引擎: stdio 控制行 + 127.0.0.1 TCP 帧通道(主进程 mirror 桥消费)
    if std::env::args_os().any(|arg| arg == "--video-host") {
        if let Err(error) = ccflash_engine::video_host::run_video_host() {
            eprintln!("[video-host] {error}");
            std::process::exit(2);
        }
        return;
    }
    // 源枚举: 一次性子命令, stdout 输出 JSON 后退出(主程序 share_sources_cmd 消费)
    if std::env::args_os().any(|arg| arg == "--list-sources") {
        match ccflash_engine::share::capture::list_sources_json() {
            Ok(value) => {
                println!("{}", serde_json::to_string(&value).expect("serialize sources"));
            }
            Err(error) => {
                eprintln!("[list-sources] {error}");
                std::process::exit(2);
            }
        }
        return;
    }
    if std::env::args_os().any(|arg| arg == "--share-host") {
        if let Err(error) = ccflash_engine::share::worker_host::run_share_host_worker() {
            eprintln!("[share-host] {error}");
            std::process::exit(2);
        }
        return;
    }
    eprintln!("ccflash-engine: 未知启动参数(支持 --share-host / --video-host / --harmony-bridge / --list-sources)");
    std::process::exit(2);
}
