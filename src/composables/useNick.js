// 设备昵称 composable: 自动昵称生成/迁移/UA-CH 精化 + 头像哈希。
// 依赖经参数注入(cfg/nickInput/saveTextPref/clampChars), 不依赖组件作用域。

import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { LS, AVATAR_POOL } from "../config.js";

export function useNick({ cfg, nickInput, saveTextPref, clampChars, diagTick, isDesktop = false }) {
  function avatarFor(nick) {
    const pool = AVATAR_POOL;
    let h = 0;
    const s = nick || cfg.value.defaultNick;
    for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0;
    return pool[Math.abs(h) % pool.length];
  }
  /* 自动设备名: Android 尽量从 UA / UA-CH 读取具体型号; iOS Safari 不暴露型号,
     只能显示 iPhone/iPad。Chrome 的 UA 缩减会把 Android 型号变成 "K", 因此
     userAgentData.getHighEntropyValues(["model"]) 是更可靠的来源(需安全上下文)。 */
  function cleanDeviceModel(raw) {
    let m = String(raw || "").replace(/\s+Build\/.*$/i, "").replace(/\s+wv$/i, "").trim();
    if (!m || /^(K|wv|Mobile|Tablet|Android|Linux)$/i.test(m)) return "";
    // 服务端昵称上限 20 字; 给 "-A" 后缀留 2 字, 否则对端只看到被截断的型号
    return clampChars(m, 18);
  }
  function uaAndroidModel() {
    const ua = navigator.userAgent;
    if (!/Android/i.test(ua)) return "";
    const hit = ua.match(/Android\s+[^;)]*;\s*([^;)]+?)(?:\s+Build\/[^;)]*)?(?:\)|;)/i);
    return cleanDeviceModel(hit && hit[1]);
  }
  /* Android 壳在 WebView 创建时注入 window.CCDevice: 优先读系统里显示的设备名称
     (用户自定义名 / 厂商型号), 比 UA 里的机型代码更接近用户认知。 */
  function nativeDeviceName() {
    try {
      const n = window.CCDevice && window.CCDevice.getDeviceName ? window.CCDevice.getDeviceName() : "";
      return cleanDeviceModel(n);
    } catch (e) { return ""; }
  }
  function autoNickBase(model) {
    if (model) return model;
    const ua = navigator.userAgent;
    let os = "设备";
    if (/iPhone/i.test(ua)) os = "iPhone";
    else if (/iPad/i.test(ua)) os = "iPad";
    else if (/Android/i.test(ua)) os = "Android";
    else if (/Macintosh|Mac OS X/i.test(ua)) os = "Mac";
    else if (/Windows/i.test(ua)) os = "Windows";
    else if (/Linux/i.test(ua)) os = "Linux";
    let br = "";
    if (/Edg\//.test(ua)) br = " Edge";
    else if (/Chrome\//.test(ua)) br = " Chrome";
    else if (/Firefox\//.test(ua)) br = " Firefox";
    else if (/Safari\//.test(ua) && !/Chrome/.test(ua)) br = " Safari";
    return `${os}${br}`;
  }
  /* 自动昵称后缀: 单个大写字母 A-H (旧版是 4 位数字, 首次启动一次性迁移;
     已分配的旧后缀(含 A-H 之外)保持不变, 只约束新生成的后缀) */
  function randomNickSuffix() {
    return String.fromCharCode(65 + Math.floor(Math.random() * 8));
  }
  const autoNick = ref((() => {
    try {
      const stored = localStorage.getItem(LS.nickAuto) || "";
      // 非旧版数字后缀的自动昵称保持不变; 旧版顺带按更长的设备名上限重新生成
      if (stored && !/-\d{4}$/.test(stored)) return stored;
      const nativeName = nativeDeviceName();
      // 旧数字后缀确定性映射 A-H(而非随机): 同型号两台设备迁移后不会随机撞到同一字母
      const legacyNum = (stored.match(/-(\d{4})$/) || [])[1];
      const suffix = legacyNum
        ? String.fromCharCode(65 + (Number(legacyNum) % 8))
        : randomNickSuffix();
      const next = `${autoNickBase(nativeName || uaAndroidModel())}-${suffix}`;
      localStorage.setItem(LS.nickAuto, next);
      // 不回：先读 pref 再决定(初始化写 pref 会把用户已存后缀覆盖成新随机值, 第二轮深检 P3)
      return next;
    } catch (e) { return cfg.value.defaultNick; }
  })());
  /* UA-CH 异步补型号: 用户没改过昵称时同步更新输入框与本地缓存, 改过则不动用户设置。 */
  (function refineAutoNick() {
    // 桌面壳(Mac/Win): 默认昵称直接用设备名称(hostname, 如 hank-li), 无字母后缀
    // (2026-12-21 用户要求; 移动壳走 CCDevice 原生名, 浏览器走 UA 逻辑不变)
    if (isDesktop) {
      void (async () => {
        try {
          const name = clampChars(String(await invoke("device_name")).trim(), 20);
          if (!name) return;
          autoNick.value = name;
          // nickInput 初始化时已被旧 autoNick("Mac-G"式)填充: 仅空或未改过自动昵称时才替换,
          // 不动用户手改的昵称(与 UA-CH apply 同语义)
          if (!nickInput.value.trim() || nickInput.value === autoNick.value) nickInput.value = name;
          try { localStorage.setItem(LS.nickAuto, name); } catch (e) { diagTick("app:catch", e); }
          saveTextPref("auto-nick", name);
        } catch (e) { diagTick("app:catch", e); }
      })();
      return;
    }
    const apply = (model) => {
      const m = cleanDeviceModel(model);
      if (!m) return;
      const old = autoNick.value;
      const suffix = (old.match(/-([A-Z])$/) || [])[1] || randomNickSuffix();
      const next = `${m}-${suffix}`;
      if (next === old) return;
      autoNick.value = next;
      if (!nickInput.value.trim() || nickInput.value === old) nickInput.value = next;
      try { localStorage.setItem(LS.nickAuto, next); } catch (e) { diagTick("app:catch", e); }
      saveTextPref("auto-nick", next);
    };
    // 壳内设备名最准确; 没有再退到 UA-CH / UA。
    const nativeName = nativeDeviceName();
    if (nativeName) {
      apply(nativeName);
      return;
    }
    try {
      const ua = navigator.userAgentData;
      if (ua && typeof ua.getHighEntropyValues === "function") {
        ua.getHighEntropyValues(["model"]).then((d) => apply(d && d.model)).catch(() => {});
        return;
      }
    } catch (e) { diagTick("app:catch", e); }
    apply(uaAndroidModel());
  })();
  return { avatarFor, cleanDeviceModel, uaAndroidModel, nativeDeviceName, autoNickBase, randomNickSuffix, autoNick };
}
