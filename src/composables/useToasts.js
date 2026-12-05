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
    toasts.value.push({ id, msg, type, action });
    if (toasts.value.length > 5) toasts.value.splice(0, toasts.value.length - 5);
    // 带操作(如"撤销")的提示停留更久, 给用户反应时间
    setTimeout(() => { toasts.value = toasts.value.filter(t => t.id !== id); }, action ? 4000 : TOAST_MS);
  }
  function runToastAction(t) {
    try { t.action && t.action.fn(); } catch (e) { diag("app:catch", e); }
    toasts.value = toasts.value.filter(x => x.id !== t.id);
  }
  return { toasts, showToast, runToastAction };
}
