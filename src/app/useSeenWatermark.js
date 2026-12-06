// 聊天已读水位: 未读计数、追平已读、条件化标已读——聊天域的"读侧"单源。
// 消息装载(loadChat/清空显示)属"写侧", 见 B1b; 本模块只管"看到哪条了"。
// 依赖全部参数注入, visibility/hasFocus 可注入以便单测(默认读真实 document)。
// 约定: 服务端封顶 200 条后条数恒定, 未读必须用 id 水位算, 不能用条数差。
import { computed, ref } from "vue";

export function useSeenWatermark({
  chatMsgs,      // ref<Array<{id, ...}>> —— 消息装载群的唯一真源(B1b 前暂住 App.vue)
  chatCovered,   // computed<boolean> —— 弹层注册表派生(见 layers.js)
  atBottom,      // ref<boolean> —— 时间线贴底状态
  visibility = () => (typeof document !== "undefined" ? document.visibilityState : "visible"),
  hasFocus = () => (typeof document !== "undefined" ? document.hasFocus() : true),
} = {}) {
  const seenChatId = ref(0);   // 最后一条已读消息 id
  const unread = computed(() => chatMsgs.value.filter((m) => m.id > seenChatId.value).length);

  function fmtUnread(n) { return n > 99 ? "99+" : String(n); }

  function setSeenToLatest() {
    const last = chatMsgs.value.length ? chatMsgs.value[chatMsgs.value.length - 1] : null;
    seenChatId.value = last ? last.id : 0;
  }

  function resetSeen() { seenChatId.value = 0; }

  function markChatSeen() {
    if (chatCovered.value) return;
    if (visibility() !== "visible" || !hasFocus()) return;
    // 上翻历史时即使窗口重新获得焦点也不能把未看的新消息清零
    if (!atBottom.value) return;
    setSeenToLatest();
  }

  return { seenChatId, unread, fmtUnread, setSeenToLatest, markChatSeen, resetSeen };
}
