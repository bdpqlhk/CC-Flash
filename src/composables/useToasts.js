// 轻提示 composable: 从 App.vue 抽出的自包含状态机(P1-2 同款风格)。
// 依赖经参数注入(diag), 不依赖组件作用域。

import { ref } from "vue";
import { TOAST_MS } from "../config.js";
import { diagTick } from "../diag.js";

export function useToasts({ diagTick: diag }) {
  const toasts = ref([]);
  let toastSeq = 0;
  function showToast(msg, type = "success", action = null) {
    // 空消息兜底(单一出口): 后端空 Err 字符串一路透传会渲染成无字黑框(2026-12-21 实锤)
    if (msg === undefined || msg === null || String(msg).trim() === "") {
      msg = "操作未完成";
      type = "error";
    }
    // 第三参两种口径: 操作对象{fn,label}(渲染可点按钮, 点击执行 fn) 与 时长选项{ms}(仅延长停留)。
    // 混用曾导致无 fn 的 {ms} 对象渲染成空按钮且点击抛错(2026-12-07 审查 P2) —— 此处归一。
    const isFnAction = action && typeof action.fn === "function";
    const ms = action && typeof action.ms === "number"
      ? action.ms
      : (isFnAction ? 4000 : TOAST_MS);
    // 同文案连发去重(远程控制重试等场景): 撤旧条目及其定时器重新入栈, 不再纵向堆叠
    const latest = toasts.value[toasts.value.length - 1];
    if (latest && latest.msg === msg && latest.type === type && !latest.action) {
      if (latest.timer) clearTimeout(latest.timer);
      toasts.value = toasts.value.filter(x => x.id !== latest.id);
    }
    const id = ++toastSeq;
    const timer = setTimeout(() => { toasts.value = toasts.value.filter(t => t.id !== id); }, ms);
    toasts.value.push({ id, msg, type, action: isFnAction ? action : null, timer });
    if (toasts.value.length > 5) toasts.value.splice(0, toasts.value.length - 5);
  }
  function runToastAction(t) {
    try { t.action && t.action.fn(); } catch (e) { diag("app:catch", e); }
    toasts.value = toasts.value.filter(x => x.id !== t.id);
  }
  return { toasts, showToast, runToastAction };
}
