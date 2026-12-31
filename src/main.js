import { createApp } from "vue";
import App from "./App.vue";
import "./style.css";
import { LS, decideInitialTheme, THEME_MIGRATE } from "./config";
import { reportUiError } from "./ui-log-report.js";

// 触屏能力(含 iPad 外接键盘/触控板 pointer:fine 场景)统一标记, 供 CSS 放大输入框与热区。
// 只认 maxTouchPoints, 不影响普通 Mac/Windows 鼠标设备。
if (navigator.maxTouchPoints > 0) {
  document.documentElement.classList.add("is-touch");
}

// Android Tauri 壳已在 MainActivity 里把系统栏/刘海 inset 加到内容根节点；
// 再叠加 CSS 的 safe-area + 18px 页头内边距会形成明显空白。这里标记平台，
// 只让 Android 壳使用更紧凑的顶部间距；iOS/浏览器仍走 safe-area。
if (("__TAURI_INTERNALS__" in window) && /Android/i.test(navigator.userAgent)) {
  document.documentElement.dataset.androidApp = "1";
}

// 普通 Android 浏览器（vivo/Chrome/微信等）自己已经处理状态栏和地址栏；
// 若继续叠加 env(safe-area-inset-top)，vivo 等内核会多留一整条空白。
// 仅非 Tauri、非 standalone 的 Android 浏览器标记，页面头部不再吃 safe-area-top。
if (!("__TAURI_INTERNALS__" in window) && /Android/i.test(navigator.userAgent)) {
  try {
    if (!window.matchMedia("(display-mode: standalone)").matches) {
      document.documentElement.dataset.androidBrowser = "1";
    }
  } catch (e) {}
}

// 挂载前先恢复上次选择的主题与明暗模式, 避免闪默认色
try {
  let t = decideInitialTheme(localStorage.getItem(LS.theme));
  if (t && THEME_MIGRATE[localStorage.getItem(LS.theme)]) {
    localStorage.setItem(LS.theme, t);
  }
  // 与 App.vue 同步的一次性迁移：整体视觉改造后首次进入信号台。
  if (localStorage.getItem("wft-signal-theme-v1") !== "1") {
    t = "signal";
    localStorage.setItem("wft-signal-theme-v1", "1");
    localStorage.setItem(LS.theme, t);
  }
  // 浏览器/移动壳首帧用上次服务端下发的配色缓存(遍6中4, 与 useTheme 决策一致,
  // 否则预上色 signal/dark 后 useTheme 切缓存值产生可见首帧闪变)
  if (typeof window !== "undefined" && !window.__TAURI_INTERNALS__) {
    const cachedTheme = localStorage.getItem("wft-ui-theme");
    if (cachedTheme) t = cachedTheme;
  }
  if (t && t !== "default") document.documentElement.dataset.theme = t;
  let m = localStorage.getItem(LS.mode) || "dark";
  if (typeof window !== "undefined" && !window.__TAURI_INTERNALS__) {
    const cachedMode = localStorage.getItem("wft-ui-mode");
    if (cachedMode) m = cachedMode;
  }
  const dark = m === "system"
    ? window.matchMedia("(prefers-color-scheme: dark)").matches
    : m === "dark";
  document.documentElement.dataset.mode = dark ? "dark" : "light";
  document.documentElement.style.colorScheme = dark ? "dark" : "light";
} catch (e) {}

const app = createApp(App);
// 全局错误兜底: 组件生命周期/watcher 内的同步异常与未处理的 Promise 拒绝不再只落控制台 ——
// 至少给用户一条可见提示, 并留一条可检索的痕迹(审查 P3)。不中断渲染, 也不做自动上报。
let lastErrToast = 0;
function reportRuntimeError(where, err) {
  const msg = String((err && (err.message || err.reason)) || err || "未知错误").replace(/\s+/g, " ").slice(0, 120);
  console.error("[ccflash]", where, err);
  reportUiError(where, err);
  // 保留最近一次未捕获错误的堆栈: WebView 控制台无法事后读取, 写入 localStorage
  // 供诊断页/本地排查读取(WKWebView 数据目录下的 LocalStorage 亦可离线查看)。
  try {
    localStorage.setItem("wft-last-error", JSON.stringify({
      where, msg, stack: String((err && err.stack) || "").slice(0, 1600), ts: Date.now(),
    }));
  } catch (e) {}
  const now = Date.now();
  if (now - lastErrToast < 3000) return;   // 同一故障风暴只提示一次
  lastErrToast = now;
  try {
    const box = document.createElement("div");
    box.setAttribute("role", "alert");
    box.style.cssText = "position:fixed;right:16px;bottom:16px;z-index:9999;max-width:320px;padding:10px 14px;border-radius:8px;background:#2a2f3a;color:#fff;font:12px/1.5 -apple-system,'PingFang SC',sans-serif;box-shadow:0 6px 24px rgba(0,0,0,.35)";
    box.textContent = "界面遇到一个问题，已跳过该操作：" + msg;
    document.body.appendChild(box);
    setTimeout(() => box.remove(), 5000);
  } catch (e) {}
}
app.config.errorHandler = (err, _instance, info) => reportRuntimeError("vue:" + info, err);
window.addEventListener("unhandledrejection", (ev) => reportRuntimeError("promise", ev.reason));
window.addEventListener("error", (ev) => { if (ev.error) reportRuntimeError("window", ev.error); });
app.mount("#app");

// PWA 仅浏览器端注册: 桌面/移动壳已有原生 App, 不需要 Service Worker。
// http://局域网IP 不是安全上下文, 浏览器会直接拒绝注册 —— 这是浏览器策略;
// https / localhost 下才注册, 并在新版本就绪时通知 App 弹「刷新」提示。
if (!("__TAURI_INTERNALS__" in window) && "serviceWorker" in navigator) {
  window.addEventListener("load", () => {
    if (!window.isSecureContext) return;
    navigator.serviceWorker.register("/sw.js").then((reg) => {
      const notify = (worker) => {
        if (!worker) return;
        worker.addEventListener("statechange", () => {
          if (worker.state === "installed" && navigator.serviceWorker.controller) {
            window.dispatchEvent(new CustomEvent("ccflash:sw-update"));
          }
        });
      };
      notify(reg.installing);
      reg.addEventListener("updatefound", () => notify(reg.installing));
      // 每次打开静默检查一次更新(浏览器另有 24h 限频)
      reg.update().catch(() => {});
    }).catch(() => {});
  });
}
