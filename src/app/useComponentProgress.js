// 组件下载进度(对话框内呈现, 2026-12-26): 下载确认框在打开期间会挡住全局
// toast(背景模糊遮罩), "下载中…"又看不到百分比 —— 进度必须进对话框本体。
// 数据源 = component://progress 全局汇点(引擎/adb/hdc/投屏组件四条下载面单点上报);
// 事件桥在 lib.rs setup 注入。模块级单例监听, 多页面共享同一状态。
import { ref } from "vue";
import { listen } from "@tauri-apps/api/event";

export const componentProgress = ref(null); // { label, pct }(下载中才有值; 完成由调用方清空)

let listening = false;

export function ensureComponentProgressListener() {
  if (listening || typeof listen !== "function") return;
  listening = true;
  listen("component://progress", (event) => {
    const payload = event?.payload || {};
    if (!payload.label || !payload.total) return;
    const pct = Math.min(100, Math.round((payload.received / payload.total) * 100));
    // <100 阶段实时刷新; 100% 由下载调用结束时的 finally 统一清空(避免闪烁)
    componentProgress.value = { label: payload.label, pct: Math.min(pct, 99) };
  }).catch(() => {
    listening = false;
  });
}

export function resetComponentProgress() {
  componentProgress.value = null;
}
