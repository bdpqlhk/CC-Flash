// 传输历史 composable: 直发记录(本机持久化, localStorage + Rust pref 双写)、
// 搜索过滤、直发回执/在途结果队列、本机稳定 sender-id。
// 依赖经参数注入(confirm/toast/invoke), 不依赖组件作用域。

import { ref, computed, watch, onUnmounted } from "vue";

export function useTransferHistory({
  diagTick, tauriInvoke, isDesktop, appConfirm, showToast, clampChars,
}) {
  const historyOpen = ref(false);        // 传输历史弹框(入口在本机身份卡右侧)
  const directReceipts = ref([]);       // 直发回执只留本机时间线
  const pendingPeerOutcomes = ref([]);
  const TRANSFER_HISTORY_KEY = "wft-transfer-history";
  /* 本机稳定发送方 id: 仅用于判断消息归属(同昵称多设备/改昵称不再错位)。
     非安全上下文(局域网 http)没有 crypto.randomUUID, 用时间戳+随机数兜底。 */
  const SENDER_ID_KEY = "wft-sender-id";
  const mySenderId = ref((() => {
    try {
      let v = localStorage.getItem(SENDER_ID_KEY);
      if (!v) {
        v = "s-" + (crypto.randomUUID
          ? crypto.randomUUID()
          : Date.now().toString(36) + Math.random().toString(36).slice(2));
        localStorage.setItem(SENDER_ID_KEY, v);
      }
      return v;
    } catch (e) {
      return "s-session-" + Math.random().toString(36).slice(2);
    }
  })());
  // WKWebView 的 localStorage 可能不落盘: 桌面/移动壳以 Rust pref 为准,
  // 两窗首启也不会各自生成不同 id 并导致自己的历史消息翻到左侧。
  if (isDesktop) {
    tauriInvoke("load_text_pref_cmd", { key: "sender-id" })
      .then((d) => {
        const v = d && d.ok ? d.value : null;
        if (typeof v === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(v)) {
          mySenderId.value = v;
          try { localStorage.setItem(SENDER_ID_KEY, v); } catch (e) { diagTick("app:catch", e); }
        } else {
          tauriInvoke("save_text_pref_cmd", { key: "sender-id", value: mySenderId.value }).catch(() => {});
        }
      })
      .catch(() => {});
  }
  const transferHistory = ref((() => {
    try {
      const saved = JSON.parse(localStorage.getItem(TRANSFER_HISTORY_KEY) || "[]");
      return Array.isArray(saved) ? saved.slice(0, 120) : [];
    } catch (e) { return []; }
  })());
  let transferHistorySaveTimer = null;
  let transferHistoryDirty = false;
  function saveTransferHistory() {
    transferHistoryDirty = true;
    const json = JSON.stringify(transferHistory.value);
    try { localStorage.setItem(TRANSFER_HISTORY_KEY, json); } catch (e) { diagTick("app:catch", e); }
    // WKWebView localStorage 可能不落盘: 桌面/移动壳额外写 Rust 文件。
    // 批量直发会逐文件触发, 300ms 合并写避免 N 次主线程 fsync。
    if (isDesktop) {
      clearTimeout(transferHistorySaveTimer);
      transferHistorySaveTimer = setTimeout(() => {
        tauriInvoke("save_transfer_history_cmd", { json }).catch(() => {});
      }, 300);
    }
  }
  // 启动回读 Rust 侧历史(桌面/移动壳); 浏览器端继续用 localStorage
  if (isDesktop) {
    tauriInvoke("load_transfer_history_cmd")
      .then((d) => {
        if (!d || !d.ok || !d.value) return;
        if (transferHistoryDirty) return;   // 启动后已产生新记录/清空, 迟到的旧文件不覆盖
        let arr;
        try { arr = JSON.parse(d.value); } catch (e) { return; }
        if (Array.isArray(arr) && arr.length && arr.length >= transferHistory.value.length) {
          // 形状校验(遍A低): pref 损坏/降级写入的异构条目不再渲染成 undefined 行
          const clean = arr.filter((h) => h && typeof h === "object" && typeof h.name === "string" && typeof h.at === "number");
          transferHistory.value = clean.slice(0, 120);
        }
      })
      .catch(() => {});
  }
  const historyQuery = ref("");
  const historyPeer = ref(null);   // 从某台设备的身份卡进入时, 只看与它的记录
  const filteredHistory = computed(() => {
    const peer = historyPeer.value;
    let list = transferHistory.value;
    if (peer) {
      list = list.filter((h) => (peer.id && h.targetId === peer.id) || (peer.name && h.targetName === peer.name));
    }
    const q = historyQuery.value.trim().toLowerCase();
    if (!q) return list;
    return list.filter((h) => {
      const type = h.kind === "file" ? "文件" : "消息";
      return `${h.targetName} ${h.name} ${type}`.toLowerCase().includes(q);
    });
  });
  function openPeerHistory(p) {
    if (!p) return;
    historyPeer.value = { id: p.id || p.ip || "", name: p.nickname || p.ip || "设备" };
    historyOpen.value = true;
  }
  async function clearTransferHistory() {
    if (!transferHistory.value.length) return;
    const yes = await appConfirm({
      title: "清空传输历史",
      message: "将删除本机保存的全部直发记录（不影响对方设备），且无法恢复。",
      confirmText: "清空", danger: true, icon: "trash",
    });
    if (!yes) return;
    transferHistory.value = [];
    historyQuery.value = "";
    historyPeer.value = null;
    saveTransferHistory();
    // 清空完成即收起历史弹框: 留着一个空列表会让用户以为"点了没反应"
    historyOpen.value = false;
    showToast("传输历史已清空");
  }
  // 关闭弹框时清掉搜索词: 下次打开默认看全量, 避免"只看到几条"的错觉
  watch(historyOpen, (v) => { if (!v) { historyQuery.value = ""; historyPeer.value = null; } });
  function recordTransfer(p, kind, name, size) {
    if (!p) return;
    transferHistory.value = [{
      id: Date.now() + "-" + Math.random().toString(36).slice(2, 6),
      targetId: p.id || p.ip || "",
      targetName: p.nickname || p.ip || "设备",
      kind,
      name: kind === "file" ? name : clampChars(String(name || ""), 80),
      ...(kind === "file" ? { size } : {}),
      at: Date.now() / 1000,
    }, ...transferHistory.value].slice(0, 120);
    saveTransferHistory();
  }
  // 回执/在途结果的自增序号: 只经函数暴露 —— 之前把数值解构出去后,
  // 调用方用 const 绑定 ++ 会抛 "Attempted to assign to readonly property."
  // (WKWebView 即"界面遇到一个问题"), 直发回执必现。
  let directReceiptSeq = 0;
  const nextDirectReceiptSeq = () => ++directReceiptSeq;
  const directSending = ref(false);
  // 卸载(HMR/重挂载)时把 300ms 合并窗口里待写的 Rust 副本立即刷出:
  // 只清定时器会让"清空历史"后重挂载读回旧文件(localStorage 已空, Rust 仍是旧列表)。
  const flushHistoryNow = () => {
    if (!transferHistorySaveTimer) return;
    clearTimeout(transferHistorySaveTimer);
    transferHistorySaveTimer = null;
    if (isDesktop) {
      tauriInvoke("save_transfer_history_cmd", { json: JSON.stringify(transferHistory.value) }).catch(() => {});
    }
  };
  // 托盘"退出"/关窗走 pagehide, 不触发 Vue 卸载: 300ms 合并窗口里的最后一条
  // 直发历史必须在此前落盘, 否则重启后丢失(第二轮深检 P3)
  if (isDesktop) window.addEventListener("pagehide", flushHistoryNow);
  onUnmounted(() => {
    if (isDesktop) window.removeEventListener("pagehide", flushHistoryNow);
    flushHistoryNow();
  });
  return {
    historyOpen, directReceipts, pendingPeerOutcomes, mySenderId,
    transferHistory, saveTransferHistory, historyQuery, historyPeer, filteredHistory,
    openPeerHistory, clearTransferHistory, recordTransfer, nextDirectReceiptSeq, directSending,
  };
}
