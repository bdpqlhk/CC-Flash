// ---------------------------------------------------------------- //
// 自检(cargo test): 同名自动改名 + 分片续传 + 下载(全量/HEAD/Range)。
// 直连 lib 起真实服务(不经 GUI/单实例), 用裸 TcpStream 走 HTTP —— 与浏览器
// 行为同源。测试文件写入实际共享目录(__e2e_ 前缀, 结束即删); start 会把测试
// 端口写进端口偏好文件, 结束时还原, 避免污染用户下次启动的地址
// ---------------------------------------------------------------- //

#[test]
fn receiver_guard_distinguishes_untargeted_and_ambiguous_requests() {
    use super::*;
    let mut h = HeaderMap::new();
    assert_eq!(check_receiver(&h, false), Ok(()));
    assert_eq!(
        check_receiver(&h, true),
        Err(StatusCode::PRECONDITION_REQUIRED)
    );
    h.insert(RECEIVER_HEADER, "another-device".parse().unwrap());
    assert_eq!(check_receiver(&h, false), Err(StatusCode::CONFLICT));
    h.insert(RECEIVER_HEADER, discovery_id().parse().unwrap());
    assert_eq!(check_receiver(&h, true), Ok(()));
    h.append(RECEIVER_HEADER, discovery_id().parse().unwrap());
    assert_eq!(check_receiver(&h, true), Err(StatusCode::CONFLICT));
}

#[test]
fn path_identity_roundtrips_api_text() {
    let base = std::path::Path::new("share");
    let name = "資料/� %FF.txt";
    assert_eq!(
        super::relative_api_name(base, &base.join(name)).as_deref(),
        Some(name)
    );
    assert_eq!(
        super::ticket_path_name("/資料/%EF%BF%BD%20%25FF.txt").as_deref(),
        Some(name)
    );
    assert!(super::ticket_path_name("/%FF").is_none());
    let query = super::upload_path_query(&"/?name=%EF%BF%BD+%25FF".parse().unwrap()).unwrap();
    assert_eq!(query["name"], "� %FF");
    assert!(super::upload_path_query(&"/?name=%FF".parse().unwrap()).is_none());
    #[cfg(unix)]
    assert_eq!(
        super::relative_api_name(base, &base.join(r"a\b")).as_deref(),
        Some(r"a\b")
    );
}

#[cfg(any(unix, windows))]
#[test]
fn path_identity_skips_unrepresentable_components() {
    #[cfg(unix)]
    let invalid = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(b"\xff").to_owned()
    };
    #[cfg(windows)]
    let invalid = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };
    let base = std::path::Path::new("share");
    let path = base.join(invalid);
    assert!(super::relative_api_name(base, &path).is_none());
    assert!(super::relative_api_name(base, &path.join("file")).is_none());
    assert_eq!(
        super::relative_api_name(&path, &path.join("file")).as_deref(),
        Some("file")
    );
    assert_ne!(super::active_key(&path), super::active_key(&base.join("�")));
}

#[test]
fn preference_migration_desktop_lan() {
    use super::desktop_lan_pref;
    use std::io::ErrorKind;
    assert!(desktop_lan_pref(Err(ErrorKind::NotFound.into())));
    assert!(desktop_lan_pref(Ok("1\n".into())));
    for saved in ["0\n", "", "invalid"] {
        assert!(!desktop_lan_pref(Ok(saved.into())));
    }
    assert!(!desktop_lan_pref(Err(ErrorKind::PermissionDenied.into())));
}

#[test]
fn preference_migration_persist_before_publish() {
    use super::persist_then_set;
    use std::{io::ErrorKind, path::PathBuf};
    let mut live = PathBuf::from("old");
    let new = PathBuf::from("new");
    assert!(persist_then_set(&mut live, new.clone(), |_| Err(
        ErrorKind::PermissionDenied.into()
    ))
    .is_err());
    assert_eq!(live, PathBuf::from("old"));
    let mut saved = None;
    persist_then_set(&mut live, new.clone(), |path| {
        saved = Some(path.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(live, new);
    assert_eq!(saved.as_ref(), Some(&live));
}

#[test]
fn quote_preview_truncates_and_strips_controls() {
    let s = "a".repeat(250);
    let q = super::quote_text(&s);
    assert_eq!(q.chars().count(), 201);
    assert!(q.ends_with('…'));
    assert_eq!(super::quote_text("x\0y\u{1}z"), "xyz");
    assert_eq!(super::quote_text(&"b".repeat(200)).chars().count(), 200);
}

#[test]
fn rate_key_normalizes_v4_mapped_and_aggregates_v6() {
    use std::net::IpAddr;
    let a: IpAddr = "::ffff:192.168.1.5".parse().unwrap();
    let b: IpAddr = "::ffff:192.168.1.6".parse().unwrap();
    assert_eq!(super::rate_key(a), "192.168.1.5".parse::<IpAddr>().unwrap());
    assert_ne!(super::rate_key(a), super::rate_key(b));
    // 纯 IPv6 仍按 /64 聚合
    let x: IpAddr = "2001:db8:1:2::1".parse().unwrap();
    let y: IpAddr = "2001:db8:1:2::2".parse().unwrap();
    assert_eq!(super::rate_key(x), super::rate_key(y));
}

#[test]
fn ticket_range_reuse_blocks_whole_file() {
    let ok = |r: &str| super::range_ticket_len(Some(r), 1000).is_some();
    // 从 0 开始的重放: 拒绝复用(续传起点必然 > 0)
    assert!(!ok("bytes=0-"));
    assert!(!ok("bytes=0-999"));
    assert!(!ok("bytes=0-100"));
    // 开放式 bytes=N- 是断点续传的常见形态, 允许
    assert!(ok("bytes=1-"));
    assert!(ok("bytes=500-999"));
    // 后缀: 尾部小段允许, 覆盖整包的后缀拒绝
    assert!(ok("bytes=-100"));
    assert!(!ok("bytes=-1000"));
    assert!(!ok("bytes=-99999"));
    // 畸形 Range: 不复用
    assert!(!ok("bytes=abc-"));
    assert!(!ok("items=0-1"));
    assert!(!super::range_ticket_len(None, 1000).is_some());
    // 超界 end 按文件末尾 clamp(2026-12-02 深查 P3): bytes=500-2000 在 1000 字节文件上
    // 应等价于 bytes=500-999(=500 字节), 而不是 401 让预览器续传失败
    assert_eq!(
        super::range_ticket_len(Some("bytes=500-2000"), 1000),
        Some(500)
    );
    assert_eq!(
        super::range_ticket_len(Some("bytes=500-999"), 1000),
        Some(500)
    );
    assert_eq!(
        super::range_ticket_len(Some("bytes=999-999999"), 1000),
        Some(1)
    );
    // 从 0 开始即使超界仍是整包重放, 继续拒绝
    assert!(!ok("bytes=0-2000"));
}

#[test]
fn export_blocklist_covers_login_exec_configs() {
    use super::export_path_blocked;
    use std::path::Path as P;
    // 2026-12-02 深查 P2-2 补齐的"登录即执行"文件
    assert!(export_path_blocked(P::new("/home/u/.vimrc")));
    assert!(export_path_blocked(P::new(
        "/home/u/.config/fish/config.fish"
    )));
    assert!(export_path_blocked(P::new(
        "/home/u/.config/systemd/user/foo.service"
    )));
    assert!(export_path_blocked(P::new(
        "C:/Users/u/Documents/WindowsPowerShell/profile.ps1"
    )));
    assert!(export_path_blocked(P::new("/home/u/.emacs.d/init.el")));
    assert!(export_path_blocked(P::new("/home/u/.tmux.conf")));
    // 原有条目仍在
    assert!(export_path_blocked(P::new("/home/u/.zshrc")));
    assert!(export_path_blocked(P::new("/home/u/.cargo/config.toml")));
    // 普通导出路径不被误伤
    assert!(!export_path_blocked(P::new(
        "/Users/u/Documents/diag-2026.zip"
    )));
    assert!(!export_path_blocked(P::new("/tmp/cc.txt")));
}

#[test]
fn pet_import_blocklist_covers_credential_stores() {
    use super::pet_import_source_blocked;
    use std::path::Path as P;
    assert!(pet_import_source_blocked(P::new("/home/u/.pgpass")));
    assert!(pet_import_source_blocked(P::new("/home/u/My.kdbx")));
    assert!(pet_import_source_blocked(P::new(
        "/Users/u/Library/Application Support/Google/Chrome/Default/Login Data"
    )));
    assert!(pet_import_source_blocked(P::new(
        "/Users/u/Library/Application Support/Google/Chrome/Default/Cookies"
    )));
    assert!(pet_import_source_blocked(P::new(
        "/home/u/.mozilla/firefox/abc.default/logins.json"
    )));
    assert!(pet_import_source_blocked(P::new(
        "/Users/u/Library/Group Containers/2BUA8C4S2C.com.1password/t/data.json"
    )));
    // 原有条目
    assert!(pet_import_source_blocked(P::new("/home/u/.ssh/id_ed25519")));
    // 普通图片/文档不被误伤(包括名字里恰好有 cookie 字样的目录)
    assert!(!pet_import_source_blocked(P::new(
        "/Users/u/Pictures/IMG_0001.png"
    )));
    assert!(!pet_import_source_blocked(P::new(
        "/Users/u/Documents/cookies-recipe.txt"
    )));
}

#[test]
fn pin_lan_tarpit_escalates_with_failures() {
    use std::time::Duration;
    assert_eq!(super::pin_lan_delay_for(0), Duration::ZERO);
    assert_eq!(
        super::pin_lan_delay_for(super::PIN_LAN_SLOW_FREE - 1),
        Duration::ZERO
    );
    assert_eq!(
        super::pin_lan_delay_for(super::PIN_LAN_SLOW_FREE),
        Duration::from_secs(1)
    );
    assert_eq!(super::pin_lan_delay_for(200), Duration::from_secs(2));
    assert_eq!(super::pin_lan_delay_for(600), Duration::from_secs(5));
    assert_eq!(super::pin_lan_delay_for(u32::MAX), Duration::from_secs(5));
}

use super::*;
use crate::test_support::state_lock;
use std::io::{Read, Write};
use std::net::TcpStream;

/// 极简 percent-encode(路径段): 测试用中文文件名过 X-Filename/URL 需要
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 裸 HTTP 客户端: 返回 (状态码, 响应头文本, 响应体)。依赖 Connection: close 让
/// hyper 回完即断, read_to_end 才有尽头
fn http_raw(port: u16, req: &str) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let pos = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("no header terminator");
    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, head, buf[pos + 4..].to_vec())
}

/// 服务是全局单例(running_slot), server 运行时 LIFECYCLE 标志(stop_generation/
/// stopping)同时被 share/worker 域测试消费 —— 全部并入 crate 级测试状态锁
/// test_support::STATE_LOCK(同一把锁): 任一时刻只有一个测试在操作这些全局。
/// 本名保留为重导出别名, 既有调用点(SERIAL.lock())零改动。
pub(crate) use crate::test_support::STATE_LOCK as SERIAL;

/// 共享目录里的符号链接不能被递归进列表（否则可列出/遍历界外目录，甚至成环）。
#[cfg(unix)]
#[test]
fn collect_files_skips_symlinked_dirs() {
    let root = std::env::temp_dir().join(format!("ccflash-symlink-test-{}", std::process::id()));
    let outside =
        std::env::temp_dir().join(format!("ccflash-symlink-outside-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("real.txt"), b"ok").unwrap();
    std::fs::write(outside.join("secret.txt"), b"no").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("linked-dir")).unwrap();
    let mut out = Vec::new();
    let mut visited = 0usize;
    collect_files(&root, &root, 0, &mut out, &mut visited);
    let names: Vec<&str> = out.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"real.txt"), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("secret")), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("linked-dir")), "{names:?}");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
}

/// 直接调用手机上行 handler，使用独立临时目录，不改用户共享目录或端口偏好。
#[test]
fn notification_events_cover_upload_delete_and_full_chat() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let share =
        std::env::temp_dir().join(format!("ccflash-notification-test-{}", std::process::id()));
    std::fs::create_dir_all(&share).unwrap();
    let peer = "192.168.1.50:43210".parse::<SocketAddr>().unwrap();
    let mut events = event_bus().subscribe();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let response = super::upload(
            State(share.clone()),
            Extension(ShareRun("fixture-run".into())),
            axum::extract::ConnectInfo(peer),
            HeaderMap::new(),
            Body::empty(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(events.try_recv().is_err(), "失败上传不得发出完成通知");

        let mut headers = HeaderMap::new();
        headers.insert("X-Filename", "phone.txt".parse().unwrap());
        headers.insert("X-File-Size", "5".parse().unwrap());
        let response = super::upload(
            State(share.clone()),
            Extension(ShareRun("fixture-run".into())),
            axum::extract::ConnectInfo(peer),
            headers,
            Body::from("hello"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(std::fs::read(share.join("phone.txt")).unwrap(), b"hello");
        // 上传成功会先记一条文件消息(chat:new), 再广播列表变更(files:changed)
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event, serde_json::json!({ "type": "chat:new" }));
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(
            event,
            serde_json::json!({ "type": "files:changed", "action": "uploaded" })
        );

        let run = ShareRun("test".into());
        let mut delete_headers = HeaderMap::new();
        delete_headers.insert("x-cc-share-run", HeaderValue::from_static("test"));
        let response = delete_file(
            State(share.clone()),
            Extension(run),
            axum::extract::ConnectInfo(peer),
            AxPath("phone.txt".into()),
            delete_headers,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        // 删除时文件事件一并清除, 同样先 chat:new 再 files:changed
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event, serde_json::json!({ "type": "chat:new" }));
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event, serde_json::json!({ "type": "files:changed" }));

        let saved = {
            let mut log = chat_log().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *log)
        };
        for i in 0..=CHAT_MAX {
            // 本测试关注历史/ID, 不测限流: 每 50 条清一次配额
            if i % 50 == 0 {
                chat_rate()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
            }
            let response = chat_post(
                axum::extract::ConnectInfo(peer),
                Json(ChatIn {
                    nickname: Some("phone".into()),
                    message: format!("message {i}"),
                    quote: None,
                    client_id: None,
                    sender_id: None,
                    direct_quote: None,
                }),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let event: serde_json::Value =
                serde_json::from_str(&events.try_recv().unwrap()).unwrap();
            assert_eq!(event["type"], "chat:new");
        }
        let mut log = chat_log().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(log.len(), CHAT_MAX);
        assert_eq!(log.back().unwrap().id, (CHAT_MAX + 1) as u64);
        *log = saved;
    });
    std::fs::remove_dir_all(share).unwrap();
}

/// 超过单条消息上限必须明确拒绝(400), 不能静默截断后仍回 ok。
#[test]
fn chat_rejects_message_over_limit() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let peer = "192.168.1.51:43210".parse::<SocketAddr>().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        chat_rate()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let too_long = "x".repeat(MSG_MAX_CHARS + 1);
        let response = chat_post(
            axum::extract::ConnectInfo(peer),
            Json(ChatIn {
                nickname: Some("test".into()),
                message: too_long,
                quote: None,
                client_id: None,
                sender_id: None,
                direct_quote: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        chat_rate()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    });
}

/// 上传一个分片: 返回 (状态码, JSON 响应)。sess = 会话 id(真实客户端按
/// 名字+大小+修改时间派生, 同会话分片同 id, 新会话新 id)
fn upload(
    port: u16,
    sess: &str,
    name: &str,
    offset: u64,
    total: u64,
    data: &[u8],
) -> (u16, serde_json::Value) {
    let head = format!(
        "POST /api/upload HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             X-Filename: {}\r\nX-File-Size: {total}\r\nX-Upload-Offset: {offset}\r\n\
             X-Upload-Id: {sess}\r\nContent-Type: application/octet-stream\r\n\
             X-Upload-Hash: test-{sess}-{offset}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
        enc(name),
        data.len()
    );
    let mut full = head.into_bytes();
    full.extend_from_slice(data);
    let req = String::from_utf8(full).unwrap();
    let (st, _h, body) = http_raw(port, &req);
    (st, serde_json::from_slice(&body).unwrap_or_default())
}

/// 回归: 共享目录里存在名为 ".ccup" 的文件时, 启动清理不得 panic, 也不得删它
#[test]
fn bare_ccup_name_does_not_panic_or_delete() {
    let tmp = std::env::temp_dir().join(format!("ccflash-bare-ccup-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let f = tmp.join(".ccup");
    std::fs::write(&f, b"user file").unwrap();
    clean_incomplete_uploads(&tmp);
    assert!(f.exists(), "名为 .ccup 的用户文件不得被删除");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// 配对码/令牌基础性质: 6 位数字、常量时间比较、失败退避窗口
#[test]
fn pin_and_token_basics() {
    for _ in 0..200 {
        let pin = new_pin();
        assert_eq!(pin.len(), 6);
        assert!(pin.bytes().all(|b| b.is_ascii_digit()));
        let n: u32 = pin.parse().unwrap();
        assert!((100_000..=999_999).contains(&n));
    }
    assert!(ct_eq("123456", "123456"));
    assert!(!ct_eq("123456", "123457"));
    assert!(!ct_eq("123456", "1234567"));
    let token = random_token();
    assert_eq!(token.len(), 12);
    assert!(token
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));

    let peer: std::net::IpAddr = "192.168.9.9".parse().unwrap();
    let now = std::time::Instant::now();
    let mut map = HashMap::new();
    for _ in 0..PIN_FAIL_FREE {
        pin_count(&mut map, peer, now);
    }
    assert!(pin_locked(
        &mut map,
        peer,
        now,
        PIN_FAIL_FREE,
        PIN_FAIL_BASE_SECS,
        PIN_FAIL_MAX_SECS
    ));
    let later = now + std::time::Duration::from_secs(PIN_FAIL_BASE_SECS + 1);
    assert!(!pin_locked(
        &mut map,
        peer,
        later,
        PIN_FAIL_FREE,
        PIN_FAIL_BASE_SECS,
        PIN_FAIL_MAX_SECS
    ));
}

/// 媒体会话: 绑定来源 IP, 过期后失效, 不消费(可重复 GET/Range)
#[test]
fn media_session_is_ip_bound_and_expiring() {
    let peer: std::net::IpAddr = "192.168.1.50".parse().unwrap();
    let other: std::net::IpAddr = "192.168.1.51".parse().unwrap();
    {
        let mut m = media_sessions().lock().unwrap_or_else(|e| e.into_inner());
        m.clear();
        m.insert(
            "abcdef123456".into(),
            MediaSession {
                peer,
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
            },
        );
    }
    assert!(media_session_allows("abcdef123456", peer));
    assert!(
        media_session_allows("abcdef123456", peer),
        "同 IP 可重复使用"
    );
    assert!(!media_session_allows("abcdef123456", other), "换 IP 不可用");
    assert!(!media_session_allows("missing", peer));
    {
        let mut m = media_sessions().lock().unwrap_or_else(|e| e.into_inner());
        m.insert(
            "expired123456".into(),
            MediaSession {
                peer,
                expires_at: std::time::Instant::now() - std::time::Duration::from_secs(1),
            },
        );
    }
    assert!(
        !media_session_allows("expired123456", peer),
        "过期会话不可用"
    );
    media_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 普通 .ccpart 是用户文件, 只有能对上 meta 会话指纹的断点才隐藏/清理
#[test]
fn part_artifact_requires_matching_session_meta() {
    let tmp = std::env::temp_dir().join(format!("ccflash-part-meta-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let user = tmp.join("report.ccpart");
    std::fs::write(&user, b"user data").unwrap();
    assert!(
        !is_part_artifact(&user, "report.ccpart"),
        "普通用户 .ccpart 不应被隐藏"
    );

    let (part, meta) = session_part_path(&tmp, "demo.bin", "session-22");
    std::fs::write(&part, b"chunk").unwrap();
    std::fs::write(&meta, b"session-22\ndemo.bin\n{}").unwrap();
    let fname = part.file_name().unwrap().to_string_lossy().to_string();
    assert!(
        is_part_artifact(&part, &fname),
        "带匹配 meta 的断点应被隐藏"
    );
    std::fs::remove_file(&meta).unwrap();
    assert!(
        !is_part_artifact(&part, &fname),
        "meta 不匹配/缺失时按用户文件处理"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn dedup_picks_first_free_variant() {
    let tmp = std::env::temp_dir().join(format!("ccflash-dedup-test-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    // 无同名 → 原样返回
    assert_eq!(dedup_rel_name(&tmp, "报告.pdf"), "报告.pdf");
    std::fs::write(tmp.join("报告.pdf"), b"x").unwrap();
    assert_eq!(dedup_rel_name(&tmp, "报告.pdf"), "报告(1).pdf");
    std::fs::write(tmp.join("报告(1).pdf"), b"x").unwrap();
    assert_eq!(dedup_rel_name(&tmp, "报告.pdf"), "报告(2).pdf");
    // 无扩展名
    std::fs::write(tmp.join("README"), b"x").unwrap();
    assert_eq!(dedup_rel_name(&tmp, "README"), "README(1)");
    // 点开头文件: 整体作 stem, 不拆出空 stem
    std::fs::write(tmp.join(".gitignore"), b"x").unwrap();
    assert_eq!(dedup_rel_name(&tmp, ".gitignore"), ".gitignore(1)");
    // 子目录: 前缀不动, 只改末段
    std::fs::create_dir_all(tmp.join("子目录")).unwrap();
    std::fs::write(tmp.join("子目录/图.png"), b"x").unwrap();
    assert_eq!(dedup_rel_name(&tmp, "子目录/图.png"), "子目录/图(1).png");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// 清理某文件名的全部会话断点产物: part 文件名带会话指纹(idhash), 需按前缀扫
fn clean_parts(share: &Path, name: &str) {
    let prefix = format!("{name}.");
    let Ok(rd) = std::fs::read_dir(share) else {
        return;
    };
    for e in rd.flatten() {
        let fn_ = e.file_name().to_string_lossy().to_string();
        if fn_.starts_with(&prefix) && (fn_.ends_with(".ccpart") || fn_.ends_with(".ccpart.meta")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 1.1.2 语义 e2e: 单请求整文件直传落盘一致; 同名再次上传 = 自动改名 (1)(2)… 不覆盖原文件
/// (断言以 final 回执与原文件保留为准); 下载/HEAD/Range/416/缺文件名链路保持
#[test]
fn upload_overwrite_then_download_e2e() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pref = port_pref_file();
    let orig_pref = std::fs::read_to_string(&pref).ok();
    let port = start(Some(17711)).expect("start server on 17711");
    let share = share_dir();
    let name = "__e2e_v112_upload.txt";
    let _ = std::fs::remove_file(share.join(name));

    // 1) 首传: 200 + 磁盘内容一致(单请求整文件)
    let (st, j) = upload(port, "any", name, 0, 6, b"AAAAAA");
    assert_eq!(st, 200, "首传应成功: {j}");
    assert_eq!(j["ok"], serde_json::json!(true));
    assert_eq!(
        std::fs::read(share.join(name)).unwrap(),
        b"AAAAAA",
        "落盘内容必须一致"
    );

    // 2) 同名再传不同内容 → 自动改存 (1), 原文件不覆盖(1.1.5/1.1.6 改名策略)
    let (st, j) = upload(port, "other", name, 0, 6, b"BBBBBB");
    assert_eq!(st, 200, "同名改名应成功: {j}");
    let v1 = "__e2e_v112_upload(1).txt";
    assert_eq!(j["final"], serde_json::json!(v1), "应改存为 (1) 变体: {j}");
    assert_eq!(
        std::fs::read(share.join(name)).unwrap(),
        b"AAAAAA",
        "原文件不得被覆盖"
    );
    assert_eq!(
        std::fs::read(share.join(v1)).unwrap(),
        b"BBBBBB",
        "(1) 应为新内容"
    );

    // 3) 下载全量(原文件)
    let (_st, _h, body) = http_raw(
        port,
        &format!(
            "GET /api/download/{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
            enc(name)
        ),
    );
    assert_eq!(body, b"AAAAAA");

    // 4) HEAD: content-length + 空体
    let (st, h, body) = http_raw(
        port,
        &format!(
            "HEAD /api/download/{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
            enc(name)
        ),
    );
    assert_eq!(st, 200);
    assert!(
        h.to_ascii_lowercase().contains("content-length: 6"),
        "head: {h}"
    );
    assert!(body.is_empty(), "HEAD 不应带响应体");

    // 5) Range 单区间 → 206
    let (st, _h, body) = http_raw(
            port,
            &format!(
                "GET /api/download/{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=1-3\r\nConnection: close\r\n\r\n",
                enc(name)
            ),
        );
    assert_eq!(st, 206);
    assert_eq!(body, b"AAA", "Range bytes=1-3 为闭区间 3 字节");

    // 6) 越界 Range → 416
    let (st, _h, _body) = http_raw(
            port,
            &format!(
                "GET /api/download/{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=100-200\r\nConnection: close\r\n\r\n",
                enc(name)
            ),
        );
    assert_eq!(st, 416);

    // 6b) 后缀区间 bytes=-3 → 206 末尾 3 字节(媒体/播放器读取尾部常用)
    let (st, _h, body) = http_raw(
            port,
            &format!(
                "GET /api/download/{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=-3\r\nConnection: close\r\n\r\n",
                enc(name)
            ),
        );
    assert_eq!(st, 206);
    assert_eq!(body, b"AAA", "Range bytes=-3 应返回末尾 3 字节");

    // 6c) 媒体会话令牌: 创建 + 带 media 下载
    let (st, _h, body) = http_raw(
            port,
            &format!(
                "POST /api/media-session HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        );
    assert_eq!(
        st,
        200,
        "媒体会话创建应成功: {}",
        String::from_utf8_lossy(&body)
    );
    let media: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let token = media["token"].as_str().unwrap_or("");
    assert!(!token.is_empty(), "媒体会话应返回 token: {media}");
    let (st, _h, body) = http_raw(
            port,
            &format!(
                "GET /api/download/{}?media={} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                enc(name), token
            ),
        );
    assert_eq!(st, 200, "媒体会话下载应成功");
    assert_eq!(body, b"AAAAAA");

    // 7) 缺 X-Filename → 400(1.1.2 协议唯一必需头之一)
    let (st, _h, _body) = http_raw(
            port,
            "POST /api/upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    assert_eq!(st, 400, "缺文件名必须 400");

    let _ = std::fs::remove_file(share.join(name));
    let _ = std::fs::remove_file(share.join("__e2e_v112_upload(1).txt"));
    stop();
    match orig_pref {
        Some(s) => {
            let _ = std::fs::write(&pref, s);
        }
        None => {
            let _ = std::fs::remove_file(&pref);
        }
    }
}

/// 进度端点(休眠保留)三态回归: 空账本/旧数字账本绝不回落预分配 part 长度谎报完成
#[test]
fn empty_or_invalid_ledger_progress_never_reports_full() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pref = port_pref_file();
    let orig_pref = std::fs::read_to_string(&pref).ok();
    let port = start(Some(17712)).expect("start server on 17712");
    let share = share_dir();
    let name = "__e2e_ledger_progress.txt";
    let _ = std::fs::remove_file(share.join(name));
    clean_parts(&share, name);

    // 场景 1: 会话已建(预分配 10 字节)、meta 第三行是空账本 {} → 必须报 0
    let (part, meta) = session_part_path(&share, name, "e2e-empty-ledger");
    std::fs::write(&part, vec![0u8; 10]).unwrap();
    std::fs::write(&meta, format!("e2e-empty-ledger\n{name}\n{{}}")).unwrap();
    let (_st, _h, body) = http_raw(
            port,
            &format!(
                "GET /api/upload_progress?name={}&id=e2e-empty-ledger&size=10 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                enc(name)
            ),
        );
    let q: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        q["received"],
        serde_json::json!(0),
        "空账本不得回落 part 长度谎报完成: {q}"
    );
    assert!(q["chunks"].is_object(), "空账本应下发空对象而非 null");

    // 场景 2: 旧版数字账本 {"0":5}(v1.1.5/6 形状) → 形状不可信, 同样必须报 0
    let (part2, meta2) = session_part_path(&share, name, "e2e-num-ledger");
    std::fs::write(&part2, vec![0u8; 10]).unwrap();
    std::fs::write(&meta2, format!("e2e-num-ledger\n{name}\n{{\"0\":5}}")).unwrap();
    let (_st, _h, body) = http_raw(
            port,
            &format!(
                "GET /api/upload_progress?name={}&id=e2e-num-ledger&size=10 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                enc(name)
            ),
        );
    let q: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        q["received"],
        serde_json::json!(0),
        "非法形状账本不得回落 part 长度: {q}"
    );
    assert!(q["chunks"].is_null(), "非法形状账本不得下发");

    let _ = std::fs::remove_file(share.join(name));
    clean_parts(&share, name);
    stop();
    match orig_pref {
        Some(s) => {
            let _ = std::fs::write(&pref, s);
        }
        None => {
            let _ = std::fs::remove_file(&pref);
        }
    }
}

/// 取消端点(休眠保留): 手工构造的会话断点可按 id 清理, 无在途 handler 时直删
#[test]
fn upload_cancel_cleans_breakpoint() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pref = port_pref_file();
    let orig_pref = std::fs::read_to_string(&pref).ok();
    let port = start(Some(17713)).expect("start server on 17713");
    let share = share_dir();
    let name = "__e2e_cancel.txt";
    let _ = std::fs::remove_file(share.join(name));
    clean_parts(&share, name);

    // 手工构造会话断点(新上传协议不再产生会话文件, 该端点为遗留休眠接口)
    let (part, meta) = session_part_path(&share, name, "e2e-cancel");
    std::fs::write(&part, b"AAAAA").unwrap();
    std::fs::write(&meta, format!("e2e-cancel\n{name}\n{{}}")).unwrap();

    let (_st, _h, body) = http_raw(
            port,
            &format!(
                "POST /api/upload_cancel?name={}&id=e2e-cancel HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                enc(name)
            ),
        );
    let q: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(q["ok"], serde_json::json!(true), "cancel 应成功: {q}");
    assert_eq!(
        q["removed"],
        serde_json::json!(true),
        "无在途 handler 时应直删: {q}"
    );
    assert!(!part.exists(), "part 应被删除");
    assert!(!meta.exists(), "meta 应被删除");

    let _ = std::fs::remove_file(share.join(name));
    clean_parts(&share, name);
    stop();
    match orig_pref {
        Some(s) => {
            let _ = std::fs::write(&pref, s);
        }
        None => {
            let _ = std::fs::remove_file(&pref);
        }
    }
}

pub(crate) fn udp_packet(id: &str, port: u64, name: &str) -> serde_json::Value {
    serde_json::json!({
    "v": PROTO_VERSION,
        "app": DISCOVERY_APP,
        "id": id,
        "name": name,
        "port": port,
        "platform": "macos",
        "busy": false
    })
}

/// 首次登记/重复包/忙碌变化的状态标记: 只有新增或字段变化才推 devices:changed。
#[test]
fn udp_ingest_reports_new_and_changed() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let src: std::net::SocketAddr = "192.168.80.20:5000".parse().unwrap();
    let mut p = udp_packet("state-device", 1688, "State");
    let a = ingest_peer_packet_ex(&p, src);
    assert!(a.new_device && a.changed, "首次登记应报告 new/changed");
    let b = ingest_peer_packet_ex(&p, src);
    assert!(!b.new_device && !b.changed, "重复同状态包不应推事件");
    p["busy"] = serde_json::json!(true);
    let c = ingest_peer_packet_ex(&p, src);
    assert!(!c.new_device && c.changed, "忙碌变化应报告 changed");
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 同一设备先经 IPv6 link-local、后经 IPv4 宣告: 应迁移到 IPv4。
/// 否则设备一直显示在线，但直发使用 `fe80::%zone` URL 在 WebView 里不可用，
/// 表现为"能给手机发消息却一直失败"。
#[test]
fn udp_ingest_prefers_ipv4_over_link_local_v6() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    // 不用 fe80::1: 它是每台 macOS lo0 的真实地址, 会被同机过滤(discovery 同机
    // 实例过滤, 2026-12-22)丢弃 —— 用合成 link-local 保持"IPv6 link-local 迁移"语义
    let v6: std::net::SocketAddr = "[fe80::db8:1]:5000".parse().unwrap();
    let v4: std::net::SocketAddr = "192.168.60.21:5000".parse().unwrap();
    let mut p = udp_packet("dual-stack-device", 1688, "Phone");
    p["tok"] = serde_json::json!("abc123");
    assert!(ingest_peer_packet_ex(&p, v6).new_device);
    let r = ingest_peer_packet_ex(&p, v4);
    assert!(r.changed, "IPv4 宣告应触发地址迁移");
    let ip = multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("dual-stack-device")
        .map(|d| d.ip.clone())
        .unwrap_or_default();
    assert_eq!(ip, "192.168.60.21", "应优先保留 IPv4 地址");
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// UDP 发现报文: 合法包登记, 自身/异常 app/系统端口/超界端口全部拒绝,
/// 昵称里的控制字符与 RTL 覆写符被剥离。
#[test]
fn udp_ingest_filters_invalid_packets() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let ip: std::net::IpAddr = "192.168.50.10".parse().unwrap();

    assert!(ingest_peer_packet(
        &udp_packet("peer-a", 1688, "MacBook"),
        ip
    ));
    assert!(
        !ingest_peer_packet(
            &serde_json::json!({"app":"evil","id":"peer-x","port":1688}),
            "192.168.50.12".parse().unwrap()
        ),
        "非 ccflash 报文必须丢弃"
    );
    assert!(
        !ingest_peer_packet(
            &udp_packet(discovery_id(), 1688, "self"),
            "127.0.0.1".parse().unwrap()
        ),
        "本机回环同 id 必须丢弃"
    );
    assert!(
        ingest_peer_packet(
            &udp_packet(discovery_id(), 1688, "cloned"),
            "192.168.50.15".parse().unwrap()
        ),
        "另一台同 id 设备(克隆配置)必须可被发现"
    );
    for bad_port in [0u64, 80, 1023, 70000] {
        assert!(
            !ingest_peer_packet(
                &udp_packet("peer-b", bad_port, "bad"),
                "192.168.50.13".parse().unwrap()
            ),
            "非法端口 {bad_port} 必须丢弃"
        );
    }
    assert!(ingest_peer_packet(
        &udp_packet("peer-c", 1688, "a\u{1}b\u{202E}c"),
        "192.168.50.14".parse().unwrap()
    ));
    let guard = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(guard.get("peer-a").map(|d| d.port), Some(1688));
    assert!(guard.contains_key("peer-c"));
    assert_eq!(guard.get("peer-c").unwrap().nickname, "abc");
    assert!(!guard.contains_key("peer-b"));
    assert_eq!(discovery_id().len(), 16, "发现 id 固定 16 位十六进制");
    drop(guard);
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 同一源 IP 只保留最新 id(重启换 id 不堆重复项); 不同 IP 的条目受 64 条上限约束。
#[test]
fn udp_ingest_dedups_same_ip_and_caps_peers() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let ip: std::net::IpAddr = "192.168.60.5".parse().unwrap();
    assert!(ingest_peer_packet(
        &tests::udp_packet("old-id", 1688, "old"),
        ip
    ));
    assert!(
        !ingest_peer_packet(&tests::udp_packet("new-id", 1689, "new"), ip),
        "同 IP 新 id 不得替换真实设备"
    );

    {
        let guard = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(guard.values().filter(|d| d.ip == "192.168.60.5").count(), 1);
        assert!(guard.contains_key("old-id"));
        assert!(!guard.contains_key("new-id"));
    }

    for i in 0..70u8 {
        let src = std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, i + 1));
        ingest_peer_packet(&tests::udp_packet(&format!("flood-{i}"), 1688, "n"), src);
    }
    let len = multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len();
    assert_eq!(len, DISCOVERY_PEERS_MAX, "peers 应恰好填满上限");

    // 满额时同 IP 的新 id 仍不能驱逐当前仍在表里的条目(取最新插入的 flood-69)
    let same_ip: std::net::IpAddr = "10.0.0.70".parse().unwrap();
    assert!(!ingest_peer_packet(
        &udp_packet("flood-69-new", 1688, "n"),
        same_ip
    ));
    {
        let guard = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(guard.len(), DISCOVERY_PEERS_MAX);
        assert!(guard.contains_key("flood-69"));
        assert!(!guard.contains_key("flood-69-new"));
    }
    // 满额时新 IP 会淘汰最旧条目后登记(可用性优先; 同一 IP 的 live 条目仍受保护)
    assert!(
        ingest_peer_packet(
            &udp_packet("flood-new-ip", 1688, "n"),
            "10.0.0.71".parse().unwrap()
        ),
        "满额后新 IP 应被接受(淘汰最旧后登记)"
    );
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 设备快照: 超过 DEVICE_TTL_SECS(1 分钟)未更新的条目被剔除; 同 ip:port 只保留最后活跃的一条。
#[test]
fn udp_device_snapshot_prunes_and_dedups_endpoint() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let now = now_f64();
    {
        let mut map = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
        map.insert(
            "a".into(),
            DeviceInfo {
                proto_v: 0,
                id: "a".into(),
                ip: "192.168.70.1".into(),
                port: 1688,
                nickname: "A".into(),
                platform: "macos".into(),
                caps: Vec::new(),
                busy: false,
                last_seen: now,
                token: String::new(),
                reachable: None,
                reach_checked_at: 0.0,
            },
        );
        map.insert(
            "b".into(),
            DeviceInfo {
                proto_v: 0,
                id: "b".into(),
                ip: "192.168.70.1".into(),
                port: 1688,
                nickname: "B".into(),
                platform: "macos".into(),
                caps: Vec::new(),
                busy: false,
                last_seen: now + 0.5,
                token: String::new(),
                reachable: None,
                reach_checked_at: 0.0,
            },
        );
        map.insert(
            "old".into(),
            DeviceInfo {
                proto_v: 0,
                id: "old".into(),
                ip: "192.168.70.2".into(),
                port: 1688,
                nickname: "O".into(),
                platform: "macos".into(),
                caps: Vec::new(),
                busy: false,
                last_seen: now - 1000.0,
                token: String::new(),
                reachable: None,
                reach_checked_at: 0.0,
            },
        );
    }
    let list = device_snapshot(now);
    assert_eq!(
        list.len(),
        1,
        "过期条目剔除 + 同端点去重后应只剩一条: {list:?}"
    );
    assert_eq!(list[0].id, "b", "同一端点保留最后活跃的条目");
    assert!(multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("old")
        .is_none());
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 安全模式(仅回环)/服务停止/未绑定端口时不得广播本机。
#[test]
fn udp_broadcast_requires_running_and_lan_access() {
    assert!(!broadcast_allowed(true, false, 1688), "安全模式不得广播");
    assert!(!broadcast_allowed(false, true, 1688), "服务停止不得广播");
    assert!(!broadcast_allowed(true, true, 0), "未绑定端口不得广播");
    assert!(broadcast_allowed(true, true, 1688));
}

/// 端到端(协议 → 登记 → HTTP): 用临时回环端口收一个真实 UDP 报文,
/// 走 `ingest_peer_packet` 登记后从 `/api/devices` 查回来。
/// 不能用 53319: 发现广播会向 53318-53321 整个范围发送, 服务自己的
/// announce 可能先到, recv_from 会拿到它而不是测试报文(时序性失败)。
#[test]
fn udp_ingest_to_http_end_to_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(rx) = UdpSocket::bind(("127.0.0.1", 0)) else {
        eprintln!("skip: 无法绑定临时回环 UDP 端口");
        return;
    };
    let rx_addr = rx.local_addr().expect("rx local addr");
    rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let pref = port_pref_file();
    let orig_pref = std::fs::read_to_string(&pref).ok();
    let port = start(Some(17714)).expect("start server on 17714");

    let tx = UdpSocket::bind(("127.0.0.1", 0)).expect("bind tx");
    tx.send_to(
        udp_packet("peer-e2e-udp", 17715, "E2E Peer")
            .to_string()
            .as_bytes(),
        rx_addr,
    )
    .expect("send udp");
    let mut buf = [0u8; 2048];
    let (n, _src) = rx.recv_from(&mut buf).expect("rx udp");
    let v: serde_json::Value = serde_json::from_slice(&buf[..n]).expect("json");
    assert!(
        ingest_peer_packet(&v, "192.168.99.99".parse().unwrap()),
        "合法报文应登记"
    );

    let (_st, _h, body) = http_raw(
        port,
        &format!(
            "GET /api/devices HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    );
    let q: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let found = q["devices"]
        .as_array()
        .map(|a| {
            a.iter()
                .any(|d| d["id"] == "peer-e2e-udp" && d["port"] == 17715)
        })
        .unwrap_or(false);
    assert!(found, "UDP 报文应出现在 /api/devices: {q}");

    stop();
    match orig_pref {
        Some(s) => {
            let _ = std::fs::write(&pref, s);
        }
        None => {
            let _ = std::fs::remove_file(&pref);
        }
    }
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 前端所有下载/预览都先发 HEAD 预检; axum 的 get() 必须自动接住 HEAD,
/// 否则浏览器端"下载失败 HTTP 405"。这里做真实 HTTP 断言。
#[test]
fn download_head_is_supported() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pref = port_pref_file();
    let orig_pref = std::fs::read_to_string(&pref).ok();
    let port = start(Some(17716)).expect("start server on 17716");
    let share = share_dir();
    let name = "__e2e_head.txt";
    let path = share.join(name);
    std::fs::write(&path, b"hello").unwrap();

    let (st, head, body) = http_raw(
        port,
        &format!(
            "HEAD /api/download/{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
            enc(name)
        ),
    );
    assert_eq!(st, 200, "HEAD 下载预检应为 200(否则前端下载全坏): {head}");
    assert!(
        head.to_ascii_lowercase().contains("content-length: 5"),
        "HEAD 应带 Content-Length: {head}"
    );
    assert!(body.is_empty(), "HEAD 不应有响应体");

    let _ = std::fs::remove_file(&path);
    stop();
    match orig_pref {
        Some(s) => {
            let _ = std::fs::write(&pref, s);
        }
        None => {
            let _ = std::fs::remove_file(&pref);
        }
    }
}

/// 构建产物(/assets/ 带内容 hash)长缓存, index.html 仍 no-store。
#[test]
fn static_assets_are_immutable_cached() {
    let path = Frontend::iter()
        .map(|p| p.to_string())
        .find(|p| p.starts_with("assets/"))
        .expect("dist/assets 应存在(先 npm run build)");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let uri: axum::http::Uri = format!("/{path}").parse().unwrap();
    let resp = rt.block_on(static_handler(uri));
    let cc = resp
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cc.contains("immutable"), "assets 应长缓存: {cc}");

    let index: axum::http::Uri = "/".parse().unwrap();
    let resp2 = rt.block_on(static_handler(index));
    assert_eq!(
        resp2
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "index.html 必须 no-store"
    );
}

fn origin_req(host: &str, origin: Option<&str>) -> axum::extract::Request {
    let mut b = axum::http::Request::builder()
        .method("GET")
        .uri("/api/files")
        .header("host", host);
    if let Some(o) = origin {
        b = b.header("origin", o);
    }
    b.body(axum::body::Body::empty()).unwrap()
}

/// 安全回归自测: 私网 Origin 只允许"跨设备"互发, 不能借浏览器打 loopback,
/// 且跨设备请求必须由中间件按 PIN 校验(不享受本机豁免)。
#[test]
fn origin_guard_blocks_lan_page_from_local_service() {
    // 自身页面: 放行且不是 cross_lan(享受本机 PIN 豁免)
    assert_eq!(
        browser_origin_guard(&origin_req(
            "192.168.1.5:1688",
            Some("http://192.168.1.5:1688")
        ))
        .ok(),
        Some(false)
    );
    // 另一台设备的私网页面 → 目标私网 IP: 放行, 但标记 cross_lan(true)
    assert_eq!(
        browser_origin_guard(&origin_req(
            "192.168.1.5:1688",
            Some("http://192.168.1.99:8080")
        ))
        .ok(),
        Some(true)
    );
    // 恶意私网页面打 127.0.0.1: 直接拒绝
    assert!(
        browser_origin_guard(&origin_req(
            "127.0.0.1:1688",
            Some("http://192.168.1.99:8080")
        ))
        .is_err(),
        "私网 Origin 不得访问 loopback"
    );
    // 公网域名 Origin: 拒绝
    assert!(
        browser_origin_guard(&origin_req("192.168.1.5:1688", Some("http://evil.com"))).is_err()
    );
    // Tauri WebView: 放行且非 cross_lan
    assert_eq!(
        browser_origin_guard(&origin_req("127.0.0.1:1688", Some("tauri://localhost"))).ok(),
        Some(false)
    );
    // 无 Origin 的非浏览器客户端: 放行
    assert_eq!(
        browser_origin_guard(&origin_req("192.168.1.5:1688", None)).ok(),
        Some(false)
    );
}

/// 聊天发送限流: 每 IP 60 条/分钟, 其他 IP 不受影响。
#[test]
fn chat_snapshot_commit_skips_older_and_equal_sequences() {
    let saved = Mutex::new(0);
    assert!(commit_chat_snapshot(&saved, 2, || true));
    for stale in [1, 2] {
        assert!(commit_chat_snapshot(&saved, stale, || panic!(
            "stale write"
        )));
    }
    assert!(commit_chat_snapshot(&saved, 3, || true));
    assert_eq!(*saved.lock().unwrap(), 3);
}

#[test]
fn chat_snapshot_commit_does_not_count_failed_writes() {
    let saved = Mutex::new(1);
    assert!(!commit_chat_snapshot(&saved, 2, || false));
    assert_eq!(*saved.lock().unwrap(), 1);
    assert!(commit_chat_snapshot(&saved, 2, || true));
    assert_eq!(*saved.lock().unwrap(), 2);
}

#[test]
fn chat_rate_limits_per_ip() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    chat_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let ip: std::net::IpAddr = "192.168.77.10".parse().unwrap();
    for _ in 0..CHAT_PER_MIN {
        assert!(chat_admit(ip));
    }
    assert!(!chat_admit(ip), "超过每分钟配额应拒绝");
    assert!(
        chat_admit("192.168.77.11".parse().unwrap()),
        "其他 IP 不受影响"
    );
    chat_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 票据开票限流: 每 IP 60 张/分钟, 其他 IP 不受影响。
#[test]
fn ticket_issue_rate_limits_per_ip() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    ticket_issue_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let ip: std::net::IpAddr = "192.168.88.10".parse().unwrap();
    for _ in 0..TICKET_ISSUE_PER_MIN {
        assert!(ticket_issue_allow(ip));
    }
    assert!(!ticket_issue_allow(ip), "超过每分钟配额应拒绝");
    assert!(
        ticket_issue_allow("192.168.88.11".parse().unwrap()),
        "其他 IP 不受影响"
    );
    ticket_issue_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// .ccup 标记识别: 新旧系统标记都隐藏成品, 用户自建/二进制文件不误判。
#[test]
fn ccup_markers_recognize_legacy_and_user_files() {
    let dir = std::env::temp_dir().join(format!("ccflash-ccup-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let final_file = dir.join("x.txt");
    std::fs::write(&final_file, b"hello").unwrap();
    let marker = dir.join(".x.txt.ccup");

    std::fs::write(&marker, b"ccflash-v1:0123456789abcdef\n5").unwrap();
    assert!(is_system_ccup(&marker), "v1.2.2 token marker 应识别");
    assert!(marker_is_incomplete(&final_file), "进行中的标记应隐藏成品");

    std::fs::write(&marker, b"0123456789abcdef\n5").unwrap();
    assert!(is_system_ccup(&marker), "旧版裸 16hex 标记应识别");
    assert!(
        marker_is_incomplete(&final_file),
        "旧版进行中标记应隐藏成品"
    );

    std::fs::write(&marker, b"ok").unwrap();
    assert!(!marker_is_incomplete(&final_file), "完成标记不应隐藏成品");

    std::fs::write(&marker, b"hello user data").unwrap();
    assert!(!is_system_ccup(&marker), "用户自建 .ccup 不应算系统标记");
    assert!(
        !marker_is_incomplete(&final_file),
        "用户 .ccup 不应锁住成品"
    );

    std::fs::write(&marker, [0xffu8, 0xfe, 0x00, 0x01]).unwrap();
    assert!(!is_system_ccup(&marker), "二进制 .ccup 不应算系统标记");

    std::fs::write(&marker, b"").unwrap();
    assert!(!is_system_ccup(&marker), "0 字节 .ccup 不应算系统标记");
    assert!(
        !marker_is_incomplete(&final_file),
        "0 字节 .ccup 不应锁住成品"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 共享剪贴板: POST 后 GET 能读回; 空内容 400; DELETE 清空。
#[test]
fn shared_clipboard_roundtrip_e2e() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pref = port_pref_file();
    let orig_pref = std::fs::read_to_string(&pref).ok();
    let port = start(Some(17730)).expect("start server on 17730");
    let text = "链接 https://example.com\n验证码 123456";
    let body = serde_json::json!({ "text": text, "from": "测试设备" }).to_string();
    let req = format!(
            "POST /api/clipboard HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
    let (st, _h, resp) = http_raw(port, &req);
    assert_eq!(
        st,
        200,
        "发布共享剪贴板应成功: {}",
        String::from_utf8_lossy(&resp)
    );

    let (st, _h, resp) = http_raw(
        port,
        &format!(
            "GET /api/clipboard HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(st, 200);
    let v: serde_json::Value = serde_json::from_slice(&resp).expect("JSON");
    assert_eq!(v["text"], serde_json::json!(text));
    assert_eq!(v["from"], serde_json::json!("测试设备"));

    // 空文本拒绝(避免把别人的共享板清成空)
    let empty = serde_json::json!({ "text": "   " }).to_string();
    let req = format!(
            "POST /api/clipboard HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            empty.len(),
            empty
        );
    let (st, _h, _) = http_raw(port, &req);
    assert_eq!(st, 400);

    let (st, _h, _) = http_raw(
        port,
        &format!(
            "DELETE /api/clipboard HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(st, 200);
    let (st, _h, resp) = http_raw(
        port,
        &format!(
            "GET /api/clipboard HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(st, 200);
    let v: serde_json::Value = serde_json::from_slice(&resp).expect("JSON");
    assert_eq!(v["text"], serde_json::json!(""));
    let _ = stop();
    // 恢复用户真实端口偏好: 测试端口不能落盘成下次启动的地址
    match orig_pref {
        Some(s) => {
            let _ = std::fs::write(&pref, s);
        }
        None => {
            let _ = std::fs::remove_file(&pref);
        }
    }
}
/// 自定义 HTTP/1.1 accept 循环必须保留 WebSocket 升级能力:
/// 连接 /ws, 发一条聊天, 收到 chat:new 事件。
#[test]
fn websocket_upgrade_and_chat_event() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pref = port_pref_file();
    let orig_pref = std::fs::read_to_string(&pref).ok();
    let port = start(Some(17740)).expect("start server on 17740");
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        use futures_util::StreamExt;
        let url = format!("ws://127.0.0.1:{port}/ws");
        let (mut ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("WebSocket 握手应成功");
        let peer: std::net::SocketAddr = "192.168.1.70:43210".parse().unwrap();
        let resp = super::chat_post(
            axum::extract::ConnectInfo(peer),
            axum::Json(super::ChatIn {
                nickname: Some("ws-test".into()),
                message: "hello ws".into(),
                quote: None,
                client_id: None,
                sender_id: None,
                direct_quote: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let mut got = false;
        for _ in 0..10 {
            let next = tokio::time::timeout(std::time::Duration::from_secs(3), ws.next()).await;
            let Ok(Some(Ok(msg))) = next else { break };
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&msg.to_string()) {
                if v.get("type").and_then(|x| x.as_str()) == Some("chat:new") {
                    got = true;
                    break;
                }
            }
        }
        assert!(got, "应通过 WebSocket 收到 chat:new 事件");
        let _ = ws.close(None).await;
    });
    stop();
    match orig_pref {
        Some(s) => {
            let _ = std::fs::write(&pref, s);
        }
        None => {
            let _ = std::fs::remove_file(&pref);
        }
    }
}

#[test]
fn executable_extensions_are_blocked_for_open() {
    for n in [
        "a.command",
        "setup.exe",
        "run.sh",
        "tool.py",
        "x.lnk",
        "x.desktop",
    ] {
        assert!(super::is_executable_name(n), "{n}");
    }
    for n in ["report.pdf", "photo.png", "notes.md"] {
        assert!(!super::is_executable_name(n), "{n}");
    }
}

#[test]
fn open_blocked_skips_exec_bit_for_directories() {
    // 回归(2026-11-27): 共享目录本身(755, x 位恒开)点"打开共享目录"曾被误拒
    assert!(
        !super::open_blocked("CC Flash", true, true),
        "普通目录带 x 位必须放行"
    );
    assert!(
        !super::open_blocked("photo.png", false, false),
        "普通文件放行"
    );
    // 安全面不回退: 上传的脚本/二进制、以及 .app 这类目录型可执行仍拦截
    assert!(super::open_blocked("run.sh", false, false), "扩展名黑名单");
    assert!(
        super::open_blocked("payload", false, true),
        "带 x 位的普通文件"
    );
    assert!(
        super::open_blocked("Evil.app", true, true),
        "目录型可执行按扩展名拦"
    );
}

/// 端到端: 对真实共享目录跑完整 open_path_cmd(含 canonicalize/守卫/系统打开)。
/// 成功会在本机弹出文件管理器窗口 —— 故默认 ignore, 手动验证时:
/// `cargo test --lib open_path_cmd_real_share_dir -- --ignored`
#[test]
#[ignore = "spawns Finder/Explorer on the real share dir; run manually"]
fn open_path_cmd_real_share_dir() {
    let share = super::share_dir();
    if !share.exists() {
        eprintln!("share dir not present, skip: {}", share.display());
        return;
    }
    let r = super::open_path_cmd(share.to_string_lossy().into_owned());
    assert_eq!(r.get("ok"), Some(&serde_json::json!(true)), "{r}");
}

#[test]
fn stored_zip_has_local_central_and_eocd() {
    let entries = vec![
        ("meta.json".to_string(), b"{}".to_vec()),
        ("logs.txt".to_string(), b"hello".to_vec()),
    ];
    let z = super::zip_store(&entries);
    assert_eq!(&z[0..4], b"PK\x03\x04");
    assert!(
        z.windows(4).any(|w| w == b"PK\x01\x02"),
        "central directory"
    );
    assert!(z.windows(4).any(|w| w == b"PK\x05\x06"), "EOCD");
    assert!(z.windows(9).any(|w| w == b"meta.json"), "UTF-8 name");
}

// Keep fixtures next to the test binary, never in the configured share.
// Exclusive creation means we never clean a pre-existing directory.
struct PublicationFixture(PathBuf);
impl PublicationFixture {
    fn new(case: &str) -> Self {
        let dir = std::env::current_exe()
            .unwrap()
            .with_file_name(format!("publication-test-{case}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn stage(&self, bytes: &[u8]) -> UploadStage {
        use std::io::Write;
        let (stage, mut f) = UploadStage::create(import_temp_name(&self.0)).unwrap();
        f.write_all(bytes).unwrap();
        f.sync_all().unwrap();
        stage
    }
}
impl Drop for PublicationFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn persistent_load_only_authorizes_missing_or_valid_files() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = PublicationFixture::new("load-guard");
    let path = fixture.0.join("chat-next-id");
    let first = OnceLock::new();
    assert_eq!(chat::load_persistent_at::<u64>(&first, path.clone()), 0);
    write_secret_atomic(first.get().unwrap(), b"47").unwrap();
    let restored = OnceLock::new();
    assert_eq!(chat::load_persistent_at::<u64>(&restored, path.clone()), 47);
    assert_eq!(restored.get(), Some(&path));

    fn blocked<T: Default + serde::de::DeserializeOwned>(path: &Path) {
        let writable = OnceLock::new();
        let _: T = chat::load_persistent_at(&writable, path.to_owned());
        assert!(writable.get().is_none());
    }
    std::fs::write(&path, b"{broken").unwrap();
    blocked::<u64>(&path);
    blocked::<SharedClip>(&path);
    blocked::<VecDeque<ChatMsg>>(&path);
    blocked::<VecDeque<StoredFileEvent>>(&path);
    assert_eq!(std::fs::read(&path).unwrap(), b"{broken");
    blocked::<SharedClip>(&fixture.0); // 真实 I/O 错误，不依赖权限或用户身份
    std::fs::write(&path, b"51").unwrap();
    assert_eq!(chat::load_persistent_at::<u64>(&OnceLock::new(), path), 51);
}

#[test]
fn file_history_isolated_across_upload_list_chat_and_delete() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = PublicationFixture::new("scope-a");
    let b = PublicationFixture::new("scope-b");
    async fn json(response: Response) -> serde_json::Value {
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let peer = || axum::extract::ConnectInfo("127.0.0.1:12345".parse().unwrap());
        let legacy: StoredFileEvent =
            serde_json::from_str(r#"{"name":"same.txt","timestamp":1,"size":4}"#).unwrap();
        assert!(legacy.scope.is_empty());
        file_events().lock().unwrap().push_back(legacy);
        for (dir, nick) in [(&a.0, "alice"), (&b.0, "bob")] {
            let mut headers = HeaderMap::new();
            headers.insert("X-Filename", "same.txt".parse().unwrap());
            headers.insert("X-File-Size", "4".parse().unwrap());
            headers.insert("X-Nickname", nick.parse().unwrap());
            headers.insert("X-Sender-Id", nick.parse().unwrap());
            let resp = super::upload(
                State(dir.clone()),
                Extension(ShareRun("fixture-run".into())),
                peer(),
                headers,
                Body::from("data"),
            )
            .await;
            assert_eq!(json(resp).await["final"], "same.txt");
        }
        {
            let mut hist = file_events().lock().unwrap();
            let bytes = serde_json::to_vec(&*hist).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("publication-test"));
            *hist = serde_json::from_slice(&bytes).unwrap();
        }
        for (dir, nick) in [(&a.0, "alice"), (&b.0, "bob")] {
            let state = State(dir.clone());
            let chat = json(chat_get(state.clone(), peer()).await).await;
            let cards = chat["files"].as_array().unwrap();
            assert_eq!(cards.len(), 1);
            assert_eq!(cards[0]["uploader"], nick);
            assert!(cards[0].get("scope").is_none());
            assert!(!chat["files"].to_string().contains("publication-test"));
            let key = format!("{}same.txt", file_scope(dir).await);
            for cold in [false, true] {
                if cold {
                    uploaders().lock().unwrap().remove(&key);
                    uploader_senders().lock().unwrap().remove(&key);
                }
                let list = json(files(state.clone(), Extension(ShareRun("test".into())), peer()).await).await;
                assert_eq!(list["files"][0]["uploader"], nick);
                assert_eq!(list["files"][0]["sender_id"], nick);
            }
            let mut headers = HeaderMap::new();
            headers.insert("x-cc-share-run", HeaderValue::from_static("test"));
            let resp = delete_file(state.clone(), Extension(ShareRun("test".into())), peer(), AxPath("same.txt".into()), headers).await;
            assert_eq!(resp.status(), StatusCode::OK);
            let chat = json(chat_get(state, peer()).await).await;
            assert_eq!(chat["files"], serde_json::json!([]));
        }
        let mut hist = file_events().lock().unwrap();
        let i = hist.iter().position(|e| e.scope.is_empty()).unwrap();
        hist.remove(i);
    });
}

#[test]
fn publication_import_is_atomic_and_leaves_no_temp() {
    // link_import_file 成功路径广播 files:changed: 持 SERIAL 防止插队并发
    // 测试的事件队列(同 publication_explicit_delete_leaves_ok_sibling, 终审 P2)
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = PublicationFixture::new("link");
    let dir = &fixture.0;
    let stage = fixture.stage(b"complete");
    let temp = stage.path.clone();
    assert!(is_part_artifact(
        &temp,
        temp.file_name().unwrap().to_str().unwrap()
    ));
    assert!(!dir.join("a.txt").exists());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let name = rt
        .block_on(super::link_import_file(stage, dir, "a.txt"))
        .expect("link");
    assert_eq!(name, "a.txt");
    assert!(!temp.exists(), "temp 应被删除");
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"complete");
}

#[test]
fn publication_exclusive_fallback_preserves_collisions() {
    let fixture = PublicationFixture::new("fallback");
    let dest = fixture.0.join("report");
    let marker = fixture.0.join(".report.ccup");
    let mut stage = fixture.stage(b"complete");
    let no_links = |_: &Path, _: &Path| Err(std::io::ErrorKind::Unsupported.into());
    std::fs::write(&marker, b"").unwrap();
    assert!(stage.publish_with(&dest, no_links).is_err());
    assert!(!dest.exists());
    assert_eq!(std::fs::read(&marker).unwrap(), b"");
    std::fs::remove_file(marker).unwrap();
    std::fs::write(&dest, b"original").unwrap();
    assert!(stage.publish_with(&dest, no_links).is_err());
    assert_eq!(std::fs::read(dest).unwrap(), b"original");
    let other = fixture.0.join("other");
    stage.publish_with(&other, no_links).unwrap();
    assert_eq!(std::fs::read(other).unwrap(), b"complete");
    assert!(!stage.path.exists());
}

#[test]
fn publication_http_preserves_existing_marker() {
    let _state = state_lock();
    let fixture = PublicationFixture::new("http");
    let marker = fixture.0.join(".note.ccup");
    std::fs::write(&marker, b"personal notes").unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("X-Filename", "note".parse().unwrap());
    headers.insert("X-File-Size", "4".parse().unwrap());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let response = rt.block_on(super::upload(
        State(fixture.0.clone()),
        Extension(ShareRun("fixture-run".into())),
        axum::extract::ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        headers,
        Body::from("data"),
    ));
    drop(rt); // wait for blocking cleanup
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(std::fs::read(marker).unwrap(), b"personal notes");
    assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 1);
}

#[test]
fn publication_legacy_recovery_preserves_ambiguous_and_occupied_names() {
    let _state = state_lock();
    let fixture = PublicationFixture::new("recovery");
    let dir = &fixture.0;
    for (name, data) in [
        (".empty.ccup", ""),
        ("empty", ""),
        (".note.ccup", "ok"),
        ("note", "keep"),
        (".old.ccup", "0123456789abcdef\n4"),
        ("old", "keep"),
        (".done.ccup", "ccflash-v1:0123456789abcdef\n4"),
        ("done", "done"),
        (".personal.ccup", "ok\nnotes"),
        ("personal", "personal"),
        (".report.ccup", "ccflash-v1:0123456789abcdef\n10"),
        ("report", "part"),
        ("report.incomplete", "existing"),
        (".report.incomplete-1.ccup", "private"),
    ] {
        std::fs::write(dir.join(name), data).unwrap();
    }
    let exhausted = recover_incomplete(&dir.join("report"), "report", 2).unwrap_err();
    assert_eq!(exhausted.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(dir.join("report")).unwrap(), b"part");
    assert!(dir.join(".report.ccup").exists());
    clean_incomplete_uploads(dir);
    assert_eq!(std::fs::read(dir.join(".note.ccup")).unwrap(), b"ok");
    assert_eq!(std::fs::read(dir.join("note")).unwrap(), b"keep");
    assert!(!is_system_ccup(&dir.join(".note.ccup")));
    assert_eq!(
        std::fs::read(dir.join(".old.ccup")).unwrap(),
        b"0123456789abcdef\n4"
    );
    assert_eq!(std::fs::read(dir.join("old")).unwrap(), b"keep");
    assert!(!dir.join(".done.ccup").exists());
    assert_eq!(std::fs::read(dir.join("done")).unwrap(), b"done");
    assert!(dir.join(".empty.ccup").exists() && dir.join("empty").exists());
    assert_eq!(
        std::fs::read(dir.join(".personal.ccup")).unwrap(),
        b"ok\nnotes"
    );
    assert!(!dir.join(".report.ccup").exists() && !dir.join("report").exists());
    assert_eq!(
        std::fs::read(dir.join("report.incomplete")).unwrap(),
        b"existing"
    );
    assert_eq!(
        std::fs::read(dir.join(".report.incomplete-1.ccup")).unwrap(),
        b"private"
    );
    assert_eq!(
        std::fs::read(dir.join("report.incomplete-2")).unwrap(),
        b"part"
    );
}

#[test]
fn publication_explicit_delete_leaves_ok_sibling() {
    // delete_file 成功路径向全局 event_bus 广播 files:changed: 不持 SERIAL 锁
    // 时会插进并发运行的 notification_events 测试队列, 吃掉其 chat:new 断言
    // (终审第 6 遍 P2: 并行 cargo test 稳定假红, HEAD 复现与本批改动无关)
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = PublicationFixture::new("delete");
    let marker = fixture.0.join(".note.ccup");
    std::fs::write(&marker, b"ok").unwrap();
    std::fs::write(fixture.0.join("note"), b"note").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-cc-share-run", HeaderValue::from_static("test"));
    let response = rt.block_on(delete_file(
        State(fixture.0.clone()),
        Extension(ShareRun("test".into())),
        axum::extract::ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        AxPath("note".to_owned()),
        headers,
    ));
    assert!(response.status().is_success());
    assert!(!fixture.0.join("note").exists());
    assert_eq!(std::fs::read(marker).unwrap(), b"ok");
}

#[test]
fn publication_cancel_requires_matching_session() {
    let fixture = PublicationFixture::new("cancel");
    let (part, meta) = session_part_path(&fixture.0, "note", "fixture");
    std::fs::write(&part, b"keep").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let cancel = || {
        rt.block_on(upload_cancel(
            State(fixture.0.clone()),
            axum::extract::ConnectInfo("127.0.0.1:12345".parse().unwrap()),
            "/api/upload_cancel?name=note&id=fixture".parse().unwrap(),
        ))
    };
    std::fs::write(&meta, b"other").unwrap();
    assert!(cancel().status().is_success());
    assert_eq!(std::fs::read(&part).unwrap(), b"keep");
    assert_eq!(std::fs::read(&meta).unwrap(), b"other");
    std::fs::write(&meta, b"fixture\nnote").unwrap();
    assert!(cancel().status().is_success());
    assert!(!part.exists() && !meta.exists());
}

#[test]
fn publication_stale_cleanup_removes_owned_and_preserves_unowned_files() {
    let fixture = PublicationFixture::new("expiry");
    let dir = &fixture.0;
    let id = "fixture-session";
    let (part, meta) = session_part_path(dir, "owned", id);
    let tmp = dir.join(format!("pending.{}.ccpart.meta.tmp", session_hash(id)));
    let unrelated = dir.join(format!("personal.{}.ccpart.meta.tmp", session_hash(id)));
    let stage = dir.join(".ccimport-123-45.ccpart");
    let other_stage = dir.join(".CCIMPORT-123-46.CCPART");
    let (unowned, wrong_meta) = session_part_path(dir, "unowned", id);
    let (fresh, fresh_meta) = session_part_path(dir, "fresh", id);
    let plain = dir.join("personal.ccpart.meta.tmp");
    for (path, data) in [
        (&part, "part"),
        (&meta, id),
        (&tmp, id),
        (&unrelated, "notes"),
        (&stage, "stage-like"),
        (&other_stage, "also stage-like"),
        (&unowned, "personal data"),
        (&wrong_meta, "wrong session"),
        (&fresh_meta, id),
        (&plain, "personal"),
    ] {
        std::fs::write(path, data).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
    }
    std::fs::write(&fresh, b"still resumable").unwrap();
    clean_stale_parts(dir);
    clean_stale_parts(dir); // metadata may have been visited before the part
    assert!(!part.exists() && !meta.exists() && !tmp.exists());
    assert_eq!(std::fs::read(unrelated).unwrap(), b"notes");
    assert_eq!(std::fs::read(stage).unwrap(), b"stage-like");
    assert_eq!(std::fs::read(other_stage).unwrap(), b"also stage-like");
    assert_eq!(std::fs::read(unowned).unwrap(), b"personal data");
    assert_eq!(std::fs::read(wrong_meta).unwrap(), b"wrong session");
    assert_eq!(std::fs::read(fresh).unwrap(), b"still resumable");
    assert_eq!(std::fs::read(fresh_meta).unwrap(), id.as_bytes());
    assert_eq!(std::fs::read(plain).unwrap(), b"personal");
}

#[test]
fn publication_capture_export_preserves_previous_file_until_commit() {
    let fixture = PublicationFixture::new("capture-export");
    let dest = fixture.0.join("recording.webm");
    let path = dest.to_str().unwrap();
    let step = super::capture_export_step;
    let begin = || {
        step(path, "", "begin", None, Some(6)).unwrap()["exportId"]
            .as_u64()
            .unwrap() as u32
    };
    let assert_old = || assert_eq!(std::fs::read(&dest).unwrap(), b"previous recording");
    let assert_no_stage = || assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 1);
    std::fs::write(&dest, b"previous recording").unwrap();

    let id = begin();
    step(path, "YWJj", "append", Some(id), None).unwrap();
    assert_old();
    let mut listed = Vec::new();
    collect_files(&fixture.0, &fixture.0, 0, &mut listed, &mut 0);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "recording.webm");
    step(path, "", "abort", Some(id), None).unwrap();
    assert_old();
    assert_no_stage();

    let id = begin();
    step(path, "YWJj", "append", Some(id), None).unwrap();
    assert!(step(path, "", "commit", Some(id), None).is_err());
    assert_old();
    assert_no_stage();

    let id = begin();
    step(path, "YWJj", "append", Some(id), None).unwrap();
    assert!(step(path, "YWJjZA==", "append", Some(id), None).is_err());
    assert_old();
    assert_no_stage();

    let id = begin();
    step(path, "YWJj", "append", Some(id), None).unwrap();
    step(path, "ZGVm", "append", Some(id), None).unwrap();
    assert_old();
    step(path, "", "commit", Some(id), None).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcdef");
    assert_no_stage();
}

#[test]
fn publication_capture_export_cleans_stage_on_failed_publish() {
    let fixture = PublicationFixture::new("capture-publish-failure");
    let dest = fixture.0.join("capture.png");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("keep"), b"keep").unwrap();
    let path = dest.to_str().unwrap();
    let step = super::capture_export_step;
    let id = step(path, "", "begin", None, Some(3)).unwrap()["exportId"]
        .as_u64()
        .unwrap() as u32;
    step(path, "YWJj", "append", Some(id), None).unwrap();
    assert!(step(path, "", "commit", Some(id), None).is_err());
    assert_eq!(std::fs::read(dest.join("keep")).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 1);

    let dest = fixture.0.join("new.png");
    let path = dest.to_str().unwrap();
    let id = step(path, "", "begin", None, Some(3)).unwrap()["exportId"]
        .as_u64()
        .unwrap() as u32;
    step(path, "YWJj", "append", Some(id), None).unwrap();
    assert!(!dest.exists());
    step(path, "", "commit", Some(id), None).unwrap();
    assert_eq!(std::fs::read(dest).unwrap(), b"abc");
    assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 2);
}

#[test]
fn import_name_avoids_collision() {
    let dir = std::env::temp_dir().join(format!(".ccflash-import-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("a.txt"), b"1");
    let p = super::unique_import_name(&dir, "a.txt");
    assert_eq!(p.file_name().unwrap().to_string_lossy(), "a (1).txt");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn diagnostics_export_writes_valid_zip() {
    let path = std::env::temp_dir().join(format!("ccflash-test-diag-{}.zip", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let r = super::export_diagnostics_to(&path.to_string_lossy());
    assert_eq!(r["ok"], true, "{r}");
    let z = std::fs::read(&path).expect("zip");
    assert_eq!(&z[0..4], b"PK\x03\x04");
    assert!(z.windows(4).any(|w| w == b"PK\x01\x02"));
    assert!(z.windows(4).any(|w| w == b"PK\x05\x06"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn save_text_file_cmd_writes_utf8() {
    let path = std::env::temp_dir().join(format!("ccflash-test-log-{}.log", std::process::id()));
    let r = super::save_text_to(&path.to_string_lossy(), "日志 ok\n");
    assert_eq!(r["ok"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "日志 ok\n");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn diagnostics_logs_redact_chat_and_paths() {
    let share = std::path::Path::new("/Users/alice/CC-Flash");
    let chat = super::redact_diagnostic_message("聊天 张三: 会议密码 ← 192.168.1.9", share);
    assert!(!chat.contains("会议密码"), "{chat}");
    assert!(!chat.contains("192.168.1.9"), "{chat}");
    let path = super::redact_diagnostic_message(
        "服务已启动 目录 /Users/alice/CC-Flash 地址 http://10.1.2.3:1688",
        share,
    );
    assert!(!path.contains("/Users/alice"), "{path}");
    assert!(!path.contains("10.1.2.3"), "{path}");
    assert!(path.contains("10.1.2.*"), "{path}");
}

#[test]
fn diagnostics_redacts_share_and_pin() {
    let e = super::diagnostics_entries();
    let names: Vec<_> = e.iter().map(|(n, _)| n.as_str()).collect();
    assert!(names.contains(&"meta.json"));
    assert!(names.contains(&"config.json"));
    assert!(names.contains(&"logs.txt"));
    let all = e
        .iter()
        .map(|(_, d)| String::from_utf8_lossy(d))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!all.contains("pinCode"), "不能包含配对码字段");
    assert!(!all.contains("chat-history"), "不能包含聊天持久化文件");
}
#[test]
fn chat_client_id_is_idempotent() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut q = super::chat_log().lock().unwrap_or_else(|e| e.into_inner());
        q.clear();
    }
    super::chat_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::NEXT_CHAT_ID.store(0, Ordering::SeqCst);
    let peer: std::net::SocketAddr = "192.168.1.88:43210".parse().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mk = || super::ChatIn {
        nickname: Some("idem".into()),
        message: "same message".into(),
        quote: None,
        client_id: Some("cid-test-1".into()),
        sender_id: None,
        direct_quote: None,
    };
    let r1 = rt.block_on(super::chat_post(
        axum::extract::ConnectInfo(peer),
        Json(mk()),
    ));
    let r2 = rt.block_on(super::chat_post(
        axum::extract::ConnectInfo(peer),
        Json(mk()),
    ));
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(r2.status(), StatusCode::OK);
    let q = super::chat_log().lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(q.len(), 1, "同一 clientId 只能入队一次");
    drop(q);
    super::chat_log()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::NEXT_CHAT_ID.store(0, Ordering::SeqCst);
}

#[test]
fn peer_binding_rejects_ip_switch_while_online() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    super::multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let id = "bind-test-01";
    let pkt = serde_json::json!({
        "app": "ccflash", "id": id, "port": 1688,
        "name": "绑定测试机", "platform": "test", "tok": "abcd1234"
    });
    let a: std::net::SocketAddr = "192.168.1.61:50000".parse().unwrap();
    let b: std::net::SocketAddr = "192.168.1.62:50000".parse().unwrap();
    let r1 = super::ingest_peer_packet_ex(&pkt, a);
    assert!(r1.new_device);
    let r2 = super::ingest_peer_packet_ex(&pkt, b);
    assert!(!r2.new_device, "在线期间同 id 从新 IP 宣告必须拒绝");
    let snap = super::device_snapshot(super::now_f64());
    assert!(snap.iter().any(|d| d.id == id && d.ip == "192.168.1.61"));
    assert!(!snap.iter().any(|d| d.id == id && d.ip == "192.168.1.62"));
    super::multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[test]
fn peer_binding_stale_cross_ip_requires_token() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    super::multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let id = "bind-stale-01";
    let a: std::net::SocketAddr = "192.168.1.71:50000".parse().unwrap();
    let b: std::net::SocketAddr = "192.168.1.72:50000".parse().unwrap();
    let pkt = |tok: &str| {
        serde_json::json!({
            "app": "ccflash", "id": id, "port": 1688,
            "name": "过期迁移测试", "platform": "test", "tok": tok
        })
    };
    assert!(super::ingest_peer_packet_ex(&pkt("aaaa1111"), a).new_device);
    // 模拟内存条目已过 3 分钟 TTL、绑定已过 90s stale(只剩持久化绑定)
    super::multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    {
        let mut m = super::peer_bindings()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(x) = m.get_mut(id) {
            x.last_seen -= 1000.0; // 超过 60s TTL
        }
    }
    // 静默后不同 token 不得接管绑定
    assert!(!super::ingest_peer_packet_ex(&pkt("bbbb2222"), b).new_device);
    // 同 token 的 DHCP/换 Wi-Fi 迁移仍允许
    assert!(super::ingest_peer_packet_ex(&pkt("aaaa1111"), b).new_device);
    let snap = super::device_snapshot(super::now_f64());
    assert!(snap.iter().any(|d| d.id == id && d.ip == "192.168.1.72"));
    super::multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 回归(2026-11-27 审查 B2-1): 同 IP 的进程重启(令牌轮换)必须立即放行,
/// 否则对端要等 600s 静默才重新接受 → App 重启后单向失联 10 分钟。
#[test]
fn peer_binding_allows_same_ip_token_rotation() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    super::multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let id = "bind-test-02";
    let a: std::net::SocketAddr = "192.168.1.71:50000".parse().unwrap();
    let p1 = serde_json::json!({
        "app": "ccflash", "id": id, "port": 1688,
        "name": "重启测试机", "platform": "test", "tok": "aaaa1111"
    });
    let r1 = super::ingest_peer_packet_ex(&p1, a);
    assert!(r1.new_device);
    // 同 IP、新进程新令牌(重启): 必须接受并刷新设备
    let p2 = serde_json::json!({
        "app": "ccflash", "id": id, "port": 1689,
        "name": "重启测试机", "platform": "test", "tok": "bbbb2222"
    });
    let r2 = super::ingest_peer_packet_ex(&p2, a);
    assert!(
        r2.new_device || r2.changed,
        "同 IP 令牌轮换必须放行, 实际: {r2:?}"
    );
    let snap = super::device_snapshot(super::now_f64());
    assert!(
        snap.iter().any(|d| d.id == id && d.port == 1689),
        "重启后的新端口必须生效"
    );
    // 跨 IP 换令牌仍拒绝(安全面不回退)
    let evil: std::net::SocketAddr = "192.168.1.99:50000".parse().unwrap();
    let p3 = serde_json::json!({
        "app": "ccflash", "id": id, "port": 1690,
        "name": "伪造者", "platform": "test", "tok": "cccc3333"
    });
    let r3 = super::ingest_peer_packet_ex(&p3, evil);
    assert!(!r3.new_device && !r3.changed, "跨 IP 换令牌必须拒绝");
    super::multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[test]
fn upload_results_roundtrip() {
    super::record_upload_result("uid-test-1", "report.pdf", 1234, None, None);
    let r = super::upload_results()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("uid-test-1")
        .cloned()
        .expect("幂等账本应记录完成结果");
    assert_eq!(r.name, "report.pdf");
    assert_eq!(r.size, 1234);
    super::upload_results()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove("uid-test-1");
}

#[test]
fn durable_upload_receipt_requires_original_file_and_root() {
    let fixture = PublicationFixture::new("receipt");
    let other = PublicationFixture::new("receipt-other");
    let original = fixture.0.join("report.txt");
    std::fs::write(&original, b"old").unwrap();
    std::fs::write(other.0.join("report.txt"), b"new").unwrap();
    let publication = UploadObject::share_root(&fixture.0)
        .zip(UploadObject::read_path(&original))
        .map(|(root, (meta, file))| UploadPublication {
            root,
            file,
            modified: meta.modified().unwrap(),
        });
    let can_verify = publication.is_some();
    #[cfg(windows)]
    assert!(can_verify, "Windows fixture volume must provide file IDs");
    let receipt: UploadDone = serde_json::from_value(serde_json::json!({
        "name": "report.txt", "size": 3, "ts": 1.0, "publication": publication,
    }))
    .unwrap();
    let receipt: UploadDone =
        serde_json::from_slice(&serde_json::to_vec(&receipt).unwrap()).unwrap();
    assert_eq!(receipt.still_published(&fixture.0), can_verify);
    assert!(!receipt.still_published(&other.0));
    std::fs::rename(&original, fixture.0.join("kept-original")).unwrap();
    std::fs::write(&original, b"new").unwrap();
    assert!(!receipt.still_published(&fixture.0));
    let legacy: UploadDone =
        serde_json::from_str(r#"{"name":"report.txt","size":3,"ts":1.0}"#).unwrap();
    assert!(!legacy.still_published(&fixture.0));
}

#[test]
fn upload_receipt_status_prevents_republishing_known_id() {
    use tower::ServiceExt;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = PublicationFixture::new("upload-status");
    let router = router(fixture.0.clone());
    let request = |method, path| {
        axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:19284".parse::<SocketAddr>().unwrap(),
            ))
    };
    let status_path = "/api/upload_status?id=receipt-fixture";
    let post = || {
        request("POST", "/api/upload")
            .header("x-upload-id", "receipt-fixture")
            .header("x-filename", "note.txt")
            .header("x-file-size", "3")
            .body(Body::from("abc"))
            .unwrap()
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let query = || async {
            let res = router
                .clone()
                .oneshot(request("GET", status_path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
            let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        assert_eq!(
            query().await,
            serde_json::json!({"ok": true, "done": false})
        );
        let res = router.clone().oneshot(post()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let path = fixture.0.join("note.txt");
        let status = query().await;
        if UploadObject::share_root(&fixture.0).is_some()
            && UploadObject::read_path(&path).is_some()
        {
            assert_eq!(status["publicationVerified"], true);
            assert_eq!(status["done"], true);
            assert_eq!(status["name"], "note.txt");
            assert_eq!(status["size"], 3);
        }
        std::fs::rename(&path, fixture.0.join("retained.txt")).unwrap();
        assert_eq!(
            query().await,
            serde_json::json!({"ok": true, "unconfirmed": true})
        );
        let res = router.clone().oneshot(post()).await.unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert!(!path.exists());
        assert_eq!(
            std::fs::read(fixture.0.join("retained.txt")).unwrap(),
            b"abc"
        );
        upload_results()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("receipt-fixture");
    });
}

#[test]
fn scoped_upload_card_router_contract() {
    use tower::ServiceExt;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = PublicationFixture::new("upload-card");
    let service = router(fixture.0.clone());
    let request = |method: &str, path: &str, run: Option<&str>, body| {
        let mut req = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1")
            .extension(axum::extract::ConnectInfo("127.0.0.1:19285".parse::<SocketAddr>().unwrap()));
        if let Some(run) = run {
            req = req.header(SHARE_RUN_HEADER, run);
        }
        req.body(body).unwrap()
    };
    let json = |res: Response| async move {
        let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let send = |req| service.clone().oneshot(req);
        let list = json(
            send(request("GET", "/api/files", None, Body::empty()))
                .await
                .unwrap(),
        )
        .await;
        let run = list["shareRun"].as_str().unwrap();
        let post = |condition| {
            let mut req = request("POST", "/api/upload", condition, Body::from("note"));
            for (key, value) in [
                ("x-filename", "note.txt"),
                ("x-file-size", "4"),
                ("x-upload-id", "upload-card-contract"),
            ] {
                req.headers_mut().insert(key, value.parse().unwrap());
            }
            req
        };
        let res = send(post(Some("other-run"))).await.unwrap();
        assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
        assert!(!fixture.0.join("note.txt").exists());
        let res = send(post(Some(run))).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json(res).await["shareRun"], run);

        let status = "/api/upload_status?id=upload-card-contract";
        let res = send(request("GET", status, Some("other-run"), Body::empty()))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
        let res = send(request("GET", status, Some(run), Body::empty()))
            .await
            .unwrap();
        let receipt = json(res).await;
        if receipt["publicationVerified"] == true {
            assert_eq!(receipt["shareRun"], run);
            assert_eq!(receipt["name"], "note.txt");
            // A lookup's router does not relabel an already published receipt.
            let lookup = router(fixture.0.clone());
            let res = lookup
                .oneshot(request("GET", status, None, Body::empty()))
                .await
                .unwrap();
            assert_eq!(json(res).await["shareRun"], run);
        } else {
            assert_eq!(receipt["unconfirmed"], true);
        }

        let path = "/api/download/note.txt";
        let native_url = format!("{path}?inline=1&shareRun={run}");
        for method in ["HEAD", "GET"] {
            for (url, condition, expected) in [
                (path, Some("other-run"), StatusCode::PRECONDITION_FAILED),
                (
                    "/api/download/note.txt?shareRun=other-run",
                    None,
                    StatusCode::PRECONDITION_FAILED,
                ),
                (
                    native_url.as_str(),
                    Some("other-run"),
                    StatusCode::PRECONDITION_FAILED,
                ),
                (native_url.as_str(), None, StatusCode::OK),
                (path, Some(run), StatusCode::OK),
                (path, None, StatusCode::OK),
            ] {
                let res = send(request(method, url, condition, Body::empty()))
                    .await
                    .unwrap();
                assert_eq!(res.status(), expected);
                if method == "GET" && expected == StatusCode::OK {
                    assert_eq!(axum::body::to_bytes(res.into_body(), 16).await.unwrap(), "note");
                }
            }
        }
        upload_results()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("upload-card-contract");
    });
}

#[test]
fn unbound_delete_returns_migration_instructions() {
    use tower::ServiceExt;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = PublicationFixture::new("delete-migration");
    let router = router(fixture.0.clone());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for path in ["/api/delete/absent", "/api/delete-bound/absent"] {
            let req = axum::http::Request::builder()
                .method("DELETE")
                .uri(path)
                .header("host", "127.0.0.1")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:19284".parse::<SocketAddr>().unwrap(),
                ))
                .body(Body::empty())
                .unwrap();
            let res = router.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
            let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let error = body["error"].as_str().unwrap();
            assert!(error.contains("GET /api/files") && error.contains("X-CC-Share-Run"));
        }
    });
}

#[test]
fn file_delete_requires_the_listing_router_run() {
    use tower::ServiceExt;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = PublicationFixture::new("delete-run");
    std::fs::write(fixture.0.join("note"), b"note").unwrap();
    let old = router(fixture.0.clone());
    let new = router(fixture.0.clone());
    let request = |method, path, run: Option<&str>| {
        let mut builder = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1")
            .extension(axum::extract::ConnectInfo("127.0.0.1:19283".parse::<SocketAddr>().unwrap()));
        if let Some(run) = run {
            builder = builder.header("x-cc-share-run", run);
        }
        builder.body(Body::empty()).unwrap()
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let res = old.oneshot(request("GET", "/api/files", None)).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let old_run = list["shareRun"].as_str().unwrap();
        for condition in [None, Some(old_run)] {
            let res = new.clone().oneshot(request("DELETE", "/api/delete-bound/note", condition)).await.unwrap();
            assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
        }
        assert!(fixture.0.join("note").exists());
        let res = new.clone().oneshot(request("GET", "/api/files", None)).await.unwrap();
        let body = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let new_run = list["shareRun"].as_str().unwrap();
        let res = new.oneshot(request("DELETE", "/api/delete-bound/note", Some(new_run))).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!fixture.0.join("note").exists());
    });
}

// ---- 发现增强: 回拨可达性 / 短代码 / 网段推断 / 地址簿校验 ---- //

#[test]
fn reach_probe_accepts_any_http_status_line() {
    use super::probe_peer_reachable;
    // 对方服务在跑但要求访问码(401): 仍算"可达"
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let _ = s.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
        }
    });
    assert!(probe_peer_reachable("127.0.0.1", port));
}

#[test]
fn reach_probe_rejects_closed_port_and_non_http_peer() {
    use super::probe_peer_reachable;
    // 端口已关闭 → 不可达
    let port = {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let p = l.local_addr().unwrap().port();
        drop(l);
        p
    };
    assert!(!probe_peer_reachable("127.0.0.1", port));
    // 连上但回的不是 HTTP → 不可达
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let _ = s.write_all(b"SSH-2.0-OpenSSH\r\n");
        }
    });
    assert!(!probe_peer_reachable("127.0.0.1", port));
    // 无法拨号的地址(link-local 无 zone)不判死
    assert!(probe_peer_reachable("fe80::1234", 1688));
}

#[test]
fn tcp_target_parses_v4_v6_and_link_local_zone() {
    use super::parse_tcp_target;
    assert_eq!(parse_tcp_target("192.168.1.8", 1688).unwrap().port(), 1688);
    assert!(parse_tcp_target("fd00::5", 1688).is_some());
    // link-local 无 zone → 无法路由 → None(调用方按"不判死"处理)
    assert!(parse_tcp_target("fe80::1", 1688).is_none());
    assert!(parse_tcp_target("not-an-ip", 1688).is_none());
}

#[test]
fn short_code_targets_reject_non_host_numbers() {
    use super::short_code_targets;
    assert!(short_code_targets("abc").is_empty());
    assert!(short_code_targets("0").is_empty());
    assert!(short_code_targets("255").is_empty());
    assert!(short_code_targets("300").is_empty());
    // 合法末段: 本机有局域网网卡时应给出候选, 且不含本机 IP
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        let has_lan = ifs
            .iter()
            .any(|i| matches!(i.ip(), std::net::IpAddr::V4(v4) if v4.is_private()));
        if has_lan {
            let t = short_code_targets("77");
            assert!(!t.is_empty());
            assert!(t.iter().all(|ip| ip.octets()[3] == 77));
        }
    }
}

#[test]
fn scan_ranges_are_capped_and_well_formed() {
    // 本机有私网网卡时: 至少 1 段, 至多 8 段, 每段 start <= end, 且都不含 /24 边界外地址
    let r = super::discovery_scan_ranges();
    assert!(r.len() <= super::DISCOVERY_SCAN_MAX_NETS);
    for (s, e, me) in r {
        assert!(u32::from(s) <= u32::from(e), "start {s} > end {e}");
        assert!(s.octets()[3] >= 1 && e.octets()[3] <= 254);
        let _ = me;
    }
}

#[test]
fn scan_range_covers_default_slash16_and_smaller_real_ranges() {
    use super::scan_range_for;
    let ip = |s: &str| u32::from(s.parse::<std::net::Ipv4Addr>().unwrap());
    // 默认自动扫描本机所在 /16: 10.161.118.43 → 10.161.0.1..10.161.255.254
    let (s, e) = scan_range_for(ip("10.161.0.0"), 0xffff_0000, ip("10.161.118.43")).unwrap();
    assert_eq!(std::net::Ipv4Addr::from(s).to_string(), "10.161.0.1");
    assert_eq!(std::net::Ipv4Addr::from(e).to_string(), "10.161.255.254");
    // /24: 按真实 host 范围
    let (s, e) = scan_range_for(ip("192.168.1.0"), 0xffffff00, ip("192.168.1.8")).unwrap();
    assert_eq!(std::net::Ipv4Addr::from(s).to_string(), "192.168.1.1");
    assert_eq!(std::net::Ipv4Addr::from(e).to_string(), "192.168.1.254");
    // /25: 只扫该半段
    let (s, e) = scan_range_for(ip("192.168.1.128"), 0xffffff80, ip("192.168.1.200")).unwrap();
    assert_eq!(std::net::Ipv4Addr::from(s).to_string(), "192.168.1.129");
    assert_eq!(std::net::Ipv4Addr::from(e).to_string(), "192.168.1.254");
    // /32 单地址: 无可扫主机
    assert!(scan_range_for(ip("10.0.0.5"), 0xffffffff, ip("10.0.0.5")).is_none());
}

#[test]
fn favorites_addr_validation_accepts_lan_only() {
    use super::is_lan_peer_str;
    assert!(is_lan_peer_str("192.168.1.8"));
    assert!(is_lan_peer_str("10.161.118.251"));
    assert!(is_lan_peer_str("fe80::1%en0"));
    assert!(is_lan_peer_str("fd00::5"));
    assert!(!is_lan_peer_str("8.8.8.8"));
    assert!(!is_lan_peer_str("example.com"));
    assert!(!is_lan_peer_str(""));
}

#[test]
fn trim_throttle_map_evicts_expired_and_caps() {
    use super::trim_throttle_map;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut m: HashMap<u32, Instant> = HashMap::new();
    m.insert(1, now - Duration::from_secs(30)); // 已过期
    m.insert(2, now);
    trim_throttle_map(&mut m, Duration::from_secs(15), 8);
    assert!(!m.contains_key(&1), "过期条目应被淘汰");
    assert!(m.contains_key(&2), "窗口内条目应保留");
    // 大量条目时按 cap 截断, 且保留最近的 128 条(不能任意丢活跃项)
    let base = Instant::now();
    let mut big: HashMap<u32, Instant> = (0..200u32)
        .map(|i| (i, base - Duration::from_millis(i as u64 * 10)))
        .collect();
    trim_throttle_map(&mut big, Duration::from_secs(15), 128);
    assert_eq!(big.len(), 128);
    assert!(big.contains_key(&0) && big.contains_key(&127));
    assert!(!big.contains_key(&128) && !big.contains_key(&199));
}

#[test]
fn devices_changed_broadcast_reaches_subscribers() {
    // 回归: broadcast_devices_changed 必须真的发事件; 写成再调用
    // schedule_devices_changed 会形成每秒自我递归的线程链, 前端永远收不到。
    let mut rx = super::event_bus().subscribe();
    super::broadcast_devices_changed();
    let msg = rx.try_recv().expect("devices:changed 应被广播");
    assert_eq!(msg, "{\"type\":\"devices:changed\"}");
}

#[cfg(test)]
#[test]
fn ingest_records_peer_proto_version() {
    let _serial = tests::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let src: std::net::IpAddr = "192.168.70.9".parse().unwrap();
    // 旧格式(无 v) → 0
    ingest_peer_packet(&tests::udp_packet("pv-old", 1688, "n"), src);
    // 新格式(v:7) → 7; 同名同 IP 更新而非新增
    let mut pkt = tests::udp_packet("pv-old", 1688, "n");
    pkt["v"] = serde_json::json!(7);
    ingest_peer_packet(&pkt, src);
    let guard = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
    let d = guard.get("pv-old").expect("device ingested");
    assert_eq!(d.proto_v, 7);
    assert_eq!(guard.len(), 1, "同名设备更新而非新增");
    drop(guard); // 先释放锁再 clear, 避免 std Mutex 自死锁
    multicast_peers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[test]
fn announce_helper_carries_proto_version() {
    let pkt = tests::udp_packet("pv-carry", 1688, "n");
    assert_eq!(
        pkt.get("v").and_then(|x| x.as_u64()),
        Some(PROTO_VERSION as u64)
    );
}
