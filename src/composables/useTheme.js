// 外观主题 composable: 6 套低饱和配色 + 亮/暗/跟随系统模式 + 服务端下发跟随。
// 依赖经参数注入(pref 双写/环境判定/nickInput getter), 不依赖组件作用域。
// 注: nickInput 在 App.vue 中定义较晚, 以 getter 注入避免 TDZ。

import { ref, computed, onUnmounted } from "vue";
import { LS, THEME_MIGRATE, decideInitialTheme } from "../config.js";

export function useTheme({
  diagTick, saveTextPref, isRealDesktop, isQrPetWindow, mobileShell, PREVIEW_MOBILE, _previewQ, nickInputOf,
}) {
  /* 6 套低饱和配色(信号台/蓝/灰/绿/紫/琥珀): 去掉微信绿与相近的石墨玫瑰,
     长时间阅读不刺眼; 被移除的选择在 main.js 启动时迁移(见 THEME_MIGRATE) */
  const THEMES = [
      { id: "signal",   name: "曜石金",   preview: "linear-gradient(135deg,#0b0e0d,#f2b441)" },
      { id: "default",  name: "深空蓝",   preview: "linear-gradient(135deg,#0d1017,#1a2233)" },
      { id: "rose",     name: "石墨玫瑰", preview: "linear-gradient(135deg,#16151a,#4a2531)" },
      { id: "mint",     name: "森林薄荷", preview: "linear-gradient(135deg,#0f1712,#1d4634)" },
      { id: "purple",   name: "暗夜紫",   preview: "linear-gradient(135deg,#15121d,#33265a)" },
      { id: "amber",    name: "墨色琥珀", preview: "linear-gradient(135deg,#141109,#4a3512)" },
  ];
  const theme = ref(decideInitialTheme((() => { try { return localStorage.getItem(LS.theme); } catch (e) { return null; } })()));   // 信号台默认; 迁移/决策规则单一出处 decideInitialTheme(P2-10)
  let mobileSignalLock = false;  // 手机 App 四页改版首次进入时锁定信号台, 避免被服务端旧配色覆盖
  function applyTheme(t) {
      if (t && t !== "default") document.documentElement.dataset.theme = t;
      else delete document.documentElement.dataset.theme;
  }
  function setTheme(id) {
      mobileSignalLock = false;
      theme.value = id;
      applyTheme(id);
      try { localStorage.setItem(LS.theme, id); } catch (e) { diagTick("app:catch", e); }
      saveTextPref("ui-theme", id);   // 桌面端选择: /api/info 下发给浏览器/移动壳跟随
  }
  try {
    // 读取时同样应用迁移: 本模块先于 main.js 本体求值, 不迁移的话升级后
    // 首次启动选择器高亮会停留在已被移除的旧 id 上(网格无高亮)
    let t = localStorage.getItem(LS.theme);
    if (!isRealDesktop) {
      // 浏览器/移动壳首帧先用上次服务端下发的配色缓存, 避免默认蓝闪一下再变
      const sv = localStorage.getItem("wft-ui-theme");
      if (sv) t = sv;
    }
    if (!t) {
      // 首装统一默认「信号台」；已有用户的显式选择保留
      t = "signal";
      try { localStorage.setItem(LS.theme, t); } catch (e) { diagTick("app:catch", e); }
    }
    if (THEME_MIGRATE[t]) {
      t = THEME_MIGRATE[t];
      try { localStorage.setItem(LS.theme, t); } catch (e) { diagTick("app:catch", e); }
    }
    // 一次性迁移：这次是整体视觉改造，旧皮肤首次升级统一进入「信号台」；
    // 迁移只做一次，之后用户在 CC设置 里仍可自由切回其他配色。
    try {
      if (localStorage.getItem("wft-signal-theme-v1") !== "1") {
        t = "signal";
        localStorage.setItem("wft-signal-theme-v1", "1");
        localStorage.setItem(LS.theme, t);
      }
    } catch (e) { diagTick("app:catch", e); }
    // 手机 App 四页改版: 首次进入统一信号台, 并把选择写回本机服务偏好;
    // 之后用户在 CONFIG 里仍可自由切换。
    try {
      if (mobileShell && localStorage.getItem("wft-mobile-signal-v2") !== "1") {
        t = "signal";
        mobileSignalLock = true;
        localStorage.setItem(LS.theme, t);
        localStorage.setItem("wft-mobile-signal-v2", "1");
        saveTextPref("ui-theme", t);
      }
    } catch (e) { diagTick("app:catch", e); }
    theme.value = t;
    applyTheme(t);   // 模块自身先应用一次, 不依赖 main.js 的读取顺序
  } catch (e) { diagTick("app:catch", e); }
  /* 配色行的"当前"标注: 色板芯片不显示名字(走 tooltip), 选中名在此回显 */
  const currentThemeName = computed(() => THEMES.find(t => t.id === theme.value)?.name || "");
  /* 主题模式(亮/暗/跟随系统)与配色正交: 配色(data-theme)定色相, 模式(data-mode)定明暗 */
  const THEME_MODES = [
      { id: "light",  name: "亮色" },
      { id: "dark",   name: "暗色" },
      { id: "system", name: "跟随系统" },
  ];
  if (PREVIEW_MOBILE) {
    const _pt = _previewQ.get("theme");
    if (_pt) setTheme(_pt);
  }
  const systemDarkMq = window.matchMedia("(prefers-color-scheme: dark)");
  const themeMode = ref((() => {
      try {
        if (!isRealDesktop) {
          const sv = localStorage.getItem("wft-ui-mode");
          if (sv) return sv;
        }
        return localStorage.getItem(LS.mode) || "dark";
      } catch (e) { return "dark"; }
  })());
  const themeModeName = computed(() => THEME_MODES.find(m => m.id === themeMode.value)?.name || "");
  function applyThemeMode() {
      // 显式写 data-mode("dark" 无对应 CSS 规则 = 默认深色), system 按当前系统外观解析
      const dark = themeMode.value === "system" ? systemDarkMq.matches : themeMode.value === "dark";
      document.documentElement.dataset.mode = dark ? "dark" : "light";
      // 同步原生控件(滚动条/自动填充/表单)的明暗, 否则系统深色 + 应用浅色时
      // 会画出突兀的深色原生控件(index.html 的 meta 只是 JS 运行前的兜底)
      document.documentElement.style.colorScheme = dark ? "dark" : "light";
      // Android 壳/浏览器: 系统栏颜色跟随明暗模式(遍6中5)
      try {
        document.querySelector('meta[name="theme-color"]')
          ?.setAttribute("content", dark ? "#0b0e0d" : "#f4f5f7");
      } catch (e) { /* 无 meta 时忽略 */ }
  }
  function setThemeMode(m) {
      themeMode.value = m;
      applyThemeMode();
      try { localStorage.setItem(LS.mode, m); } catch (e) { diagTick("app:catch", e); }
      saveTextPref("ui-mode", m);   // 同步给浏览器/移动壳
  }
  // 悬浮球窗跟随主窗运行时切换: storage 事件只在同源的"其他"窗口触发, 主窗 setTheme/
  // setThemeMode/saveNick 写 localStorage 时这里即时应用, 不再停在启动时的旧皮肤(X2-7)
  const onStorageFollow = (e) => {
    if (!isQrPetWindow || !e.key) return;
    try {
      if (e.key === LS.theme && e.newValue) {
        const t = THEME_MIGRATE[e.newValue] || e.newValue;
        theme.value = t;
        applyTheme(t);
      } else if (e.key === LS.mode && e.newValue) {
        themeMode.value = e.newValue;
        applyThemeMode();
      } else if (e.key === LS.nick && e.newValue) {
        nickInputOf().value = e.newValue;
      }
    } catch (_) { diagTick("app:catch", _); }
  };
  window.addEventListener("storage", onStorageFollow);
  /* 浏览器/移动壳跟随桌面端配色: 服务端 /api/info 下发 pref */
  function applyServerUiTheme(d) {
      // 设计预览(?mobilePreview=1&theme=…)以 URL 为准, 不让模拟/真实服务的配色覆盖
      if (PREVIEW_MOBILE) return;
      if (isRealDesktop || !d || mobileSignalLock) return;
      const t = typeof d.uiTheme === "string" ? d.uiTheme : "";
      const m = typeof d.uiMode === "string" ? d.uiMode : "";
      if (t && THEMES.some((x) => x.id === t) && t !== theme.value) {
        theme.value = t;
        applyTheme(t);
        try { localStorage.setItem("wft-ui-theme", t); } catch (e) { diagTick("app:catch", e); }
      }
      if (m && ["light", "dark", "system"].includes(m) && m !== themeMode.value) {
        themeMode.value = m;
        applyThemeMode();
        try { localStorage.setItem("wft-ui-mode", m); } catch (e) { diagTick("app:catch", e); }
      }
  }
  if (typeof systemDarkMq.addEventListener === "function") systemDarkMq.addEventListener("change", applyThemeMode);
  else if (typeof systemDarkMq.addListener === "function") systemDarkMq.addListener(applyThemeMode);
  onUnmounted(() => {
      if (typeof systemDarkMq.removeEventListener === "function") systemDarkMq.removeEventListener("change", applyThemeMode);
      else if (typeof systemDarkMq.removeListener === "function") systemDarkMq.removeListener(applyThemeMode);
      // 跨窗跟随用的 storage 监听同样要反注册: 否则 HMR/重挂载后回调叠加
      window.removeEventListener("storage", onStorageFollow);
  });
  applyThemeMode();   // 初始落地(与 main.js 挂载前兜底双保险, 并覆盖系统外观在启动间隙的变化)
  return { THEMES, theme, currentThemeName, THEME_MODES, themeMode, themeModeName, applyThemeMode, setTheme, setThemeMode, applyTheme, applyServerUiTheme };
}
