use std::sync::Mutex;

// 嵌入资源台账(方案A长效机制): 每次嵌入记录压缩后体积, 构建结束打印占比报告,
// 防止新组件悄悄入场放大发行包。
static EMBEDDED_ASSETS: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

fn record_asset(name: &str, bytes: u64) {
    EMBEDDED_ASSETS
        .lock()
        .expect("embedded asset ledger")
        .push((name.to_string(), bytes));
}

fn print_asset_report() {
    let assets = EMBEDDED_ASSETS.lock().expect("embedded asset ledger");
    if assets.is_empty() {
        return;
    }
    let total: u64 = assets.iter().map(|(_, size)| size).sum();
    let flag = |on: bool| if on { "on" } else { "off" };
    let mut detail = String::new();
    for (name, size) in assets.iter() {
        detail.push_str(&format!("{name}={:.2}MiB ", *size as f64 / 1048576.0));
    }
    println!(
        "cargo:warning=[ccflash] 嵌入资源 {:.2} MiB (mirror-harmony={} mirror-airplay={}): {}",
        total as f64 / 1048576.0,
        flag(std::env::var_os("CARGO_FEATURE_MIRROR_HARMONY").is_some()),
        flag(std::env::var_os("CARGO_FEATURE_MIRROR_AIRPLAY").is_some()),
        detail.trim_end(),
    );
}

fn main() {
    #[cfg(target_os = "macos")]
    compile_iphone_capture();
    prepare_phone_assets();
    #[cfg(windows)]
    configure_windows_pe_version();
    print_asset_report();
    tauri_build::build()
}

fn prepare_phone_assets() {
    use std::env;
    use std::path::PathBuf;

    if env::var_os("CARGO_FEATURE_PHONE_MIRROR").is_none() {
        return;
    }
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if matches!(target_os.as_str(), "android" | "ios") {
        return;
    }
    // 投屏组件平台化门控(方案A): 鸿蒙/AirPlay 组件按 feature 选嵌,
    // 精简包剔除后单组件体积立省 5.75MiB。嵌入缺失由 provider_for_platform
    // 的 feature 门控在运行期返回明确错误兜底。
    let harmony_enabled = env::var_os("CARGO_FEATURE_MIRROR_HARMONY").is_some();
    let airplay_enabled = env::var_os("CARGO_FEATURE_MIRROR_AIRPLAY").is_some();
    // 非 macOS(或 phone-mirror 关闭)时鸿蒙/AirPlay 选择块整体缺席, 三个变量只作
    // 占位防 unused —— 覆盖 linux/windows host 与 mac+精简组合(2026-12-22 CI 实锤)
    #[cfg(not(all(feature = "phone-mirror", target_os = "macos")))]
    let _ = (harmony_enabled, airplay_enabled, &target_arch);
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let out = PathBuf::from(env::var("OUT_DIR").expect("out dir"));
    #[cfg(feature = "phone-mirror")]
    compress_file(
        &manifest.join("resources/scrcpy-server"),
        &out.join("scrcpy-server.zst"),
    );
    // harmony/airplay 组件依赖 phone-mirror: 该 feature 关闭时本块编译剔除,
    // 同时避免引用被 cfg 掉的 compress_file/compress_gzip_file。
    #[cfg(all(feature = "phone-mirror", target_os = "macos"))]
    if target_os == "macos" {
        if harmony_enabled {
            for (source, output) in [
                ("resources/unpack200-aarch64", "unpack200-aarch64.zst"),
                ("resources/unpack200-x86_64", "unpack200-x86_64.zst"),
                ("resources/harmony-bridge.jar", "harmony-bridge.jar.zst"),
            ] {
                compress_file(&manifest.join(source), &out.join(output));
            }
            #[cfg(feature = "phone-mirror")]
            compress_gzip_file(
                &manifest.join("resources/hosscrcpy.pack.gz"),
                &out.join("hosscrcpy.pack.zst"),
            );
        }
        if airplay_enabled && target_arch == "aarch64" {
            for (source, output) in [
                (
                    "resources/airplay/arcflow-airplay-receiver",
                    "airplay-receiver.zst",
                ),
                (
                    "resources/airplay/arcflow-video-bridge",
                    "airplay-video-bridge.zst",
                ),
            ] {
                compress_file(&manifest.join(source), &out.join(output));
            }
        }
    }
}

// zstd 仅随 phone-mirror 组件嵌入启用; 关闭 phone-mirror 的组合构建不编译本函数。
#[cfg(feature = "phone-mirror")]
fn compress_file(source: &std::path::Path, destination: &std::path::Path) {
    use std::fs::File;
    use std::io::{BufReader, BufWriter, Write};

    println!("cargo:rerun-if-changed={}", source.display());
    let input = File::open(source).expect("open embedded resource");
    let output = File::create(destination).expect("create compressed resource");
    let mut encoder =
        zstd::stream::Encoder::new(BufWriter::new(output), 19).expect("create zstd encoder");
    std::io::copy(&mut BufReader::new(input), &mut encoder).expect("compress embedded resource");
    encoder
        .finish()
        .expect("finish zstd compression")
        .flush()
        .expect("flush compressed resource");
    record_asset(
        destination.file_name().unwrap_or(destination.as_os_str()).to_string_lossy().as_ref(),
        std::fs::metadata(destination).map(|m| m.len()).unwrap_or(0),
    );
}

// 唯一调用点在 macOS 鸿蒙段内(2026-12-22 CI 实锤: linux+phone-mirror 组合死代码)
#[cfg(all(feature = "phone-mirror", target_os = "macos"))]
fn compress_gzip_file(source: &std::path::Path, destination: &std::path::Path) {
    use flate2::read::GzDecoder;
    use std::fs::File;
    use std::io::{BufReader, BufWriter, Write};

    println!("cargo:rerun-if-changed={}", source.display());
    let input = GzDecoder::new(BufReader::new(
        File::open(source).expect("open gzip resource"),
    ));
    let output = File::create(destination).expect("create compressed resource");
    let mut encoder =
        zstd::stream::Encoder::new(BufWriter::new(output), 19).expect("create zstd encoder");
    std::io::copy(&mut BufReader::new(input), &mut encoder).expect("recompress gzip resource");
    encoder
        .finish()
        .expect("finish zstd compression")
        .flush()
        .expect("flush compressed resource");
    record_asset(
        destination.file_name().unwrap_or(destination.as_os_str()).to_string_lossy().as_ref(),
        std::fs::metadata(destination).map(|m| m.len()).unwrap_or(0),
    );
}

#[cfg(target_os = "macos")]
fn compile_iphone_capture() {
    use std::env;
    use std::path::PathBuf;
    use std::process::Command;

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let source = manifest.join("resources/iphone-capture.swift");
    let info_plist = manifest.join("resources/iphone-capture-info.plist");
    let output = PathBuf::from(env::var("OUT_DIR").expect("out dir")).join("iphone-capture");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("unsupported macOS architecture for iPhone capture: {other:?}"),
    };
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", info_plist.display());
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let deployment = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into());
    let target = format!("{arch}-apple-macos{deployment}");
    let status = Command::new("xcrun")
        .args([
            "swiftc",
            "-O",
            "-whole-module-optimization",
            "-target",
            &target,
            source.to_str().expect("swift source path"),
            "-Xlinker",
            "-sectcreate",
            "-Xlinker",
            "__TEXT",
            "-Xlinker",
            "__info_plist",
            "-Xlinker",
            info_plist.to_str().expect("plist path"),
            "-o",
            output.to_str().expect("swift output path"),
        ])
        .status()
        .expect("failed to launch swiftc for iPhone capture helper");
    assert!(
        status.success(),
        "swiftc failed to build the iPhone capture helper"
    );
    let sign = Command::new("codesign")
        .args([
            "--force",
            "--sign",
            "-",
            "--identifier",
            "com.ccflash.iphone-capture",
            output.to_str().expect("swift output path"),
        ])
        .status()
        .expect("failed to ad-hoc sign iPhone capture helper");
    assert!(
        sign.success(),
        "codesign failed for the iPhone capture helper"
    );
    compress_helper(&output);
    // 鸿蒙视频桥随 mirror-harmony 门控编译: 精简包跳过 swiftc(省构建期)与嵌入
    if env::var_os("CARGO_FEATURE_MIRROR_HARMONY").is_none() {
        return;
    }
    let bridge_source = manifest.join("resources/harmony-video-bridge.swift");
    let bridge_output =
        PathBuf::from(env::var("OUT_DIR").expect("out dir")).join("harmony-video-bridge");
    println!("cargo:rerun-if-changed={}", bridge_source.display());
    let bridge_status = Command::new("xcrun")
        .args([
            "swiftc",
            "-O",
            "-whole-module-optimization",
            "-target",
            &target,
            bridge_source.to_str().expect("swift source path"),
            "-o",
            bridge_output.to_str().expect("swift output path"),
        ])
        .status()
        .expect("failed to launch swiftc for Harmony video bridge");
    assert!(
        bridge_status.success(),
        "swiftc failed to build the Harmony video bridge"
    );
    let bridge_sign = Command::new("codesign")
        .args([
            "--force",
            "--sign",
            "-",
            "--identifier",
            "com.ccflash.harmony-video-bridge",
            bridge_output.to_str().expect("swift output path"),
        ])
        .status()
        .expect("failed to ad-hoc sign Harmony video bridge");
    assert!(
        bridge_sign.success(),
        "codesign failed for the Harmony video bridge"
    );
    compress_helper(&bridge_output);
}

#[cfg(target_os = "macos")]
fn compress_helper(source: &std::path::Path) {
    let compressed = source.with_extension("zst");
    compress_file(source, &compressed);
}

#[cfg(windows)]
fn configure_windows_pe_version() {
    use std::env;
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-env-changed=CCFLASH_BUILD_VERSION");
    let Ok(tag) = env::var("CCFLASH_BUILD_VERSION") else {
        return;
    };
    let Some((base, build)) = tag.rsplit_once('.') else {
        return;
    };
    if base != env!("CARGO_PKG_VERSION") {
        return; // Normal three-part release; no fourth PE field needed.
    }
    // tauri-build maps numeric SemVer metadata to the fourth fixed PE field.
    // Override only inside this resource compiler process: the bundler keeps
    // its original filenames and the NSIS template manages DisplayVersion.
    let mut config: serde_json::Value =
        serde_json::from_str(&env::var("TAURI_CONFIG").unwrap_or_else(|_| "{}".into())).unwrap();
    config["version"] = format!("{base}+{build}").into();
    env::set_var("TAURI_CONFIG", config.to_string());
}
