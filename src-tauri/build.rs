fn main() {
    #[cfg(windows)]
    configure_windows_pe_version();
    tauri_build::build()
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
