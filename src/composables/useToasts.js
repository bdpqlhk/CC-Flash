// 轻提示 composable: 从 App.vue 抽出的自包含状态机(P1-2 同款风格)。
// 依赖经参数注入(diag), 不依赖组件作用域。

import { ref } from "vue";
import { TOAST_MS } from "../config.js";
import { diagTick } from "../diag.js";

export function useToasts({ diagTick: diag }) {
  const toasts = ref([]);
  let toastSeq = 0;
  function showToast(msg, type = "success", action = null) {
    const id = ++toastSeq;
    // 第三参两种口径: 操作对象{fn,label}(渲染可点按钮, 点击执行 fn) 与 时长选项{ms}(仅延长停留)。
    // 混用曾导致无 fn 的 {ms} 对象渲染成空按钮且点击抛错(2026-12-07 审查 P2) —— 此处归一。
    const isFnAction = action && typeof action.fn === "function";
    const ms = action && typeof action.ms === "number"
      ? action.ms
      : (isFnAction ? 4000 : TOAST_MS);
    toasts.value.push({ id, msg, type, action: isFnAction ? action : null });
    if (toasts.value.length > 5) toasts.value.splice(0, toasts.value.length - 5);
    setTimeout(() => { toasts.value = toasts.value.filter(t => t.id !== id); }, ms);
  }
  function runToastAction(t) {
    try { t.action && t.action.fn(); } catch (e) { diag("app:catch", e); }
    toasts.value = toasts.value.filter(x => x.id !== t.id);
  }
  return { toasts, showToast, runToastAction };
}
