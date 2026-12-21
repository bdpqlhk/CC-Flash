// 云端服务凭证统一读取: 讯飞语音 + 百度 OCR 的 key 集中在一个配置文件管理,
// 用户只编辑 ~/.ccflash-cloud.json 一处即可调整两个服务。
// 读取优先级(高→低):
//   1. 环境变量(便于 CI/无头验证, 不落盘)
//   2. ~/.ccflash-cloud.json 统一配置(0600, 按服务分段, 本文件为唯一推荐编辑处)
//   3. 各服务旧版独立文件(~/.ccflash-xfyun.json / ~/.ccflash-baidu-ocr.json, 向后兼容)
// 统一文件结构:
// {
//   "xfyun":     { "app_id": "..", "api_key": "..", "api_secret": ".." },
//   "baidu_ocr": { "api_key": "..", "secret_key": ".." }
// }
// 字段名与各服务旧文件完全一致; 值为空字符串/缺失 = 该服务未配置。
// 测试进程不读写真实用户文件(与 voice.rs/paths.rs 同纪律)。

use serde_json::Value;
use std::path::PathBuf;

const CLOUD_FILE: &str = ".ccflash-cloud.json";
const LEGACY_XFYUN_FILE: &str = ".ccflash-xfyun.json";
const LEGACY_BAIDU_FILE: &str = ".ccflash-baidu-ocr.json";

fn home() -> PathBuf {
    // Android/iOS 壳: HOME 语义无效, 用 lib.rs 注入的平台数据目录
    // (与 xfyun_pref_file/running_mark 同教训, 终审第 3 遍 P3 家族)
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if let Some(d) = crate::server::ws::platform_default_dir() {
        return PathBuf::from(d);
    }
    #[cfg(target_os = "windows")]
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:".into());
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
}

fn cloud_file() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!(".ccflash-cloud-test-{}", std::process::id()));
    }
    home().join(CLOUD_FILE)
}

fn legacy_file(legacy: &str) -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!(".ccflash-{legacy}-test-{}", std::process::id()));
    }
    home().join(legacy)
}

/// 按服务名取分段(xfyun / baidu_ocr); 统一文件优先, 旧文件兜底。
fn service_section(service: &str, legacy_file_name: &str) -> Option<Value> {
    if let Ok(raw) = std::fs::read_to_string(cloud_file()) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let sec = v.get(service).cloned().unwrap_or(Value::Null);
            if sec.is_object() {
                return Some(sec);
            }
        }
    }
    let raw = std::fs::read_to_string(legacy_file(legacy_file_name)).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    // 旧文件可能是整段对象(直接当分段), 也可能自带同名包裹层
    if v.get(service).is_some() {
        v.get(service).cloned()
    } else {
        Some(v)
    }
}

fn str_field(sec: &Value, key: &str) -> Option<String> {
    sec.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 讯飞三元组(app_id, api_key, api_secret)。
pub(crate) fn xfyun() -> Option<(String, String, String)> {
    let sec = service_section("xfyun", LEGACY_XFYUN_FILE)?;
    Some((
        str_field(&sec, "app_id")?,
        str_field(&sec, "api_key")?,
        str_field(&sec, "api_secret")?,
    ))
}

/// 百度 OCR 二元组(api_key, secret_key)。
pub(crate) fn baidu_ocr() -> Option<(String, String)> {
    let sec = service_section("baidu_ocr", LEGACY_BAIDU_FILE)?;
    Some((str_field(&sec, "api_key")?, str_field(&sec, "secret_key")?))
}
