// 手动发送 composable: 按 IP:端口 匹配设备直发文本/文件(含草稿保留与重试幂等)。
// 依赖经参数注入(chooser/直发/身份校验), 不依赖组件作用域。

import { ref, computed } from "vue";
import { identityError } from "../peer-send.js";

export function useManualSend({
  diagTick, showToast, isDesktop, PREVIEW_MOBILE, readLocalClipboardText,
  pinDestination, checkDestination, openPinnedChooser, takeChooserPin,
  folderPickBlocked, filterUploadDepth, acquireDrop,
  isLanHost, freshDestination, endpointKey, directSendText, directSendFiles, newClientMsgId,
}) {
  const manualSendOpen = ref(false);
  const manualAddr = ref("");
  const manualText = ref("");
  const manualFiles = ref([]);
  const manualSending = ref(false);
  let manualAbortCtrl = null;
  // 手动发送的文本幂等键: 响应丢失后重试沿用同一个 clientId，避免对方
  // 聊天里出现两条相同消息(聊天页的 sendChat 已有同款机制)。
  let manualDraftId = "";
  let manualDraftText = "";
  const sendDialogTarget = ref(null);   // 草稿绑定的接收设备；关闭面板不解除绑定
  const sendTab = ref("files");         // files | folder | text | clipboard
  const sendDialogName = computed(() => {
    const p = sendDialogTarget.value || parseManualTarget(manualAddr.value);
    return p ? (p.nickname || p.ip || "设备") : "手动目标";
  });
  const sendDialogStatus = computed(() => {
    if (manualSending.value) return "发送中…";
    if (manualFiles.value.length) return `${manualFiles.value.length} 个文件已选择`;
    if (manualText.value.trim()) return "文本已就绪";
    return "等待添加文件";
  });
  const sendDialogReady = computed(() => {
    if (manualSending.value) return false;
    const p = sendDialogTarget.value || parseManualTarget(manualAddr.value);
    return !!(p && (manualFiles.value.length || manualText.value.trim()));
  });
  function pickManualFiles() { openPinnedChooser("manualFileInput", "dialog"); }
  function pickManualFolder() {
    if (folderPickBlocked()) return;
    openPinnedChooser("manualDirInput", "dialog");
  }
  function pickManualPhotos() { openPinnedChooser("manualPhotoInput", "dialog"); }
  function onSendDrop(e) { return acquireDrop(e.dataTransfer, pinDestination("dialog")); }
  function setSendTab(t) {
    sendTab.value = t;
    if (t === "clipboard" && !manualText.value.trim()) loadClipboardForSend();
  }
  async function loadClipboardForSend() {
    const pin = pinDestination("dialog");
    try {
      const text = await readLocalClipboardText();
      if (!checkDestination(pin)) return;
      if (text) manualText.value = text;
      else showToast("剪贴板为空或当前页面无法读取", "error");
    } catch (e) {
      showToast("剪贴板为空或当前页面无法读取", "error");
    }
  }
  function openManualSend() {
    // 浏览器跨源直发会先被 connect-src 'self' 拦截；不放开 CSP，改为明确提示，
    // 浏览器保留聊天室/共享文件，跨设备直发走桌面端或手机 App。
    if (!isDesktop && !PREVIEW_MOBILE) {
      showToast("浏览器端不支持跨设备直发，请使用桌面端或手机 App", "error");
      return;
    }
    sendTab.value = "files";
    manualSendOpen.value = true;
    // 保留上次取消/失败时的地址、文本与已选文件, 方便直接重试。
    // 成功发送后 submitManualSend 会清空文本/文件(地址保留)。
  }
  function closeManualSend() {
    // 发送中关闭/取消: 必须中止批次，不能把整个 App 锁在弹框里。
    if (manualSending.value && manualAbortCtrl) {
      try { manualAbortCtrl.abort(); } catch (_) { diagTick("app:catch", _); }
    }
    manualSendOpen.value = false;
  }
  function discardManualDraft() {
    if (manualSending.value) return;
    manualText.value = "";
    manualFiles.value = [];
    manualDraftId = "";
    manualDraftText = "";
    sendDialogTarget.value = null;
  }
  function parseManualTarget(raw) {
    let s = String(raw || "").trim();
    if (!s) return null;
    s = s.replace(/^https?:\/\//i, "").split("/")[0];
    let host = s;
    let port = 1688;
    if (s.startsWith("[")) {
      const end = s.indexOf("]");
      if (end < 0) return null;
      host = s.slice(1, end);
      if (s[end + 1] === ":") port = Number(s.slice(end + 2));
    } else if ((s.match(/:/g) || []).length === 1) {
      const i = s.lastIndexOf(":");
      host = s.slice(0, i);
      port = Number(s.slice(i + 1));
    }
    host = host.replace(/%25/gi, "%").trim();
    if (!host || !isLanHost(host) || !(port > 0 && port <= 65535)) return null;
    return { id: `manual-${host}:${port}`, nickname: `手动 ${host}`, ip: host, port, platform: "manual" };
  }
  function onManualFiles(e) {
    const files = Array.from(e.target.files || []);
    const pin = takeChooserPin(e.target);
    e.target.value = "";
    if (files.length) appendManualFiles(files, pin);
  }
  function appendManualFiles(list, pin) {
    if (!checkDestination(pin)) return;
    const files = filterUploadDepth(list);
    if (!files.length) return;
    // 与 composer 同口径的 2000 上限(发送面板此前完全无界, 第三轮终局 P3)
    if (manualFiles.value.length + files.length > 2000) {
      showToast("单批最多 2000 个文件，请分批发送", "error");
      return;
    }
    manualFiles.value = manualFiles.value.concat(files);
  }
  function removeManualFile(i) { manualFiles.value.splice(i, 1); }
  async function submitManualSend() {
    if (manualSending.value) return;
    let p = sendDialogTarget.value || parseManualTarget(manualAddr.value);
    if (!p) { showToast("请输入 IP 或 IP:端口，例如 10.161.118.123", "error"); return; }
    const text = manualText.value.trim() ? manualText.value : "";
    const files = manualFiles.value.slice();
    if (!text && !files.length) { showToast("请输入文本或选择文件", "error"); return; }
    manualSending.value = true;
    const ctl = new AbortController();
    manualAbortCtrl = ctl;
    try {
      // A typed address is not a receiver identity. Bind it once for this draft,
      // including retries, instead of guessing an ID or trusting an old address PIN.
      if (!sendDialogTarget.value) {
        try {
          const resolved = await freshDestination(p, ctl.signal, true);
          const cur = parseManualTarget(manualAddr.value);
          if (ctl.signal.aborted || !manualSendOpen.value || !cur || endpointKey(p) !== endpointKey(cur)) return;
          sendDialogTarget.value = p = resolved;
        } catch (_) { showToast(identityError, "error"); return; }
      }
      let allOk = true;
      if (text) {
        if (manualDraftText !== text || !manualDraftId) {
          manualDraftText = text;
          manualDraftId = newClientMsgId();
        }
        const tOk = await directSendText(p, text, { signal: ctl.signal, clientId: manualDraftId });
        if (tOk && manualText.value === text) {
          // 只在用户没有继续编辑时清空; 发送期间新输入的内容不能被吞掉
          manualText.value = "";
          manualDraftId = "";
          manualDraftText = "";
        }
        allOk = tOk && allOk;
      }
      if (files.length && !ctl.signal.aborted) {
        const fRes = await directSendFiles(p, files, { manual: true, signal: ctl.signal });
        // 待核对文件只留元数据；尚未开始的文件保留在草稿里。
        if (fRes.sent.size || fRes.uncertainIndex >= 0) {
          manualFiles.value = manualFiles.value.filter(f => !fRes.sent.has(f) && f !== files[fRes.uncertainIndex]);
        }
        allOk = fRes.allOk && allOk;
      }
      if (ctl.signal.aborted || !manualSendOpen.value) return;
      // 只有全部成功才关闭弹框；失败/超时保留未成功的文本与文件供重试。
      if (allOk && !manualText.value && !manualFiles.value.length) {
        manualDraftId = "";
        manualDraftText = "";
        sendDialogTarget.value = null;
        manualSendOpen.value = false;
      }
    } finally {
      manualSending.value = false;
      if (manualAbortCtrl === ctl) manualAbortCtrl = null;
    }
  }
  return {
    manualSendOpen, manualAddr, manualText, manualFiles, manualSending,
    sendDialogTarget, sendTab, sendDialogName, sendDialogStatus, sendDialogReady,
    pickManualFiles, pickManualFolder, pickManualPhotos, onSendDrop, setSendTab,
    loadClipboardForSend, openManualSend, closeManualSend, discardManualDraft,
    parseManualTarget, onManualFiles, appendManualFiles, removeManualFile, submitManualSend,
  };
}
