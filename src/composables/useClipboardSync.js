// 共享剪贴板 composable: 服务端共享槽 <-> 本机系统剪贴板同步
// (桌面壳默认关, 手机 App 与浏览器默认开)。
// 依赖经参数注入(api/sessionEpoch getter), 不依赖组件作用域。
// 注: sessionEpoch 是 App.vue 里会自增的裸 let, 必须以 getter 注入, 闭包才能读到新值。

import { ref } from "vue";
import { API } from "../config.js";
import { readText as readClipboardText, writeText as writeClipboardText } from "@tauri-apps/plugin-clipboard-manager";

export function useClipboardSync({
  diagTick, showToast, apiFetch, apiBase, serviceDown,
  sessionEpoch, curNickOf, running, isDesktop, isQrPetWindow, tauriInvoke,
}) {
  /* 系统剪贴板自动同步（本机服务内）: 桌面壳默认关(隐私保守, 需显式开启);
     手机 App 壳与浏览器默认开(粘贴即回传/接收)。见下方默认值分支。 */
  const CLIP_SYNC_KEY = "wft-clip-sync";
  /* 默认值: 手机 App 壳与浏览器 = 开(粘贴即回传/接收, 双向即贴即用);
     桌面壳 = 关(隐私保守, CC设置 显式开启)。用户显式设置后以存储为准。 */
  const isMobileUA = /Android|iPhone|iPad|Mobile/i.test(navigator.userAgent);
  const clipSyncEnabled = ref((() => {
    try {
      const stored = localStorage.getItem(CLIP_SYNC_KEY);
      if (stored !== null) return stored === "1";
      return isMobileUA || !isDesktop;   // 手机壳/浏览器默认开; 桌面壳默认关
    } catch (e) { return isMobileUA || !isDesktop; }
  })());
  function setClipSyncEnabled(v) {
    clipSyncEnabled.value = !!v;
    try { localStorage.setItem(CLIP_SYNC_KEY, v ? "1" : "0"); } catch (e) { diagTick("app:catch", e); }
    if (isDesktop) {
      tauriInvoke("save_text_pref_cmd", { key: "clip-sync", value: v ? "1" : "0" }).catch(() => {});
    }
    if (v) { if (running.value) initClipboardSync(); }
    else {
      stopClipboardSync();
      // 关闭即清共享槽(审查 X2-3): 否则最后同步的敏感文本仍持久在
      // shared-clipboard.json, LAN 任意设备 GET /api/clipboard 还能读回
      clearSharedClipSlot();
    }
  }
  function toggleClipSync() {
    setClipSyncEnabled(!clipSyncEnabled.value);
    showToast(clipSyncEnabled.value
      ? "已开启剪贴板同步：与连接本机服务的设备共享文本；电脑 App 与手机 App 之间请用发送面板「剪贴板」投递"
      : "已关闭系统剪贴板自动同步");
  }
  const sharedClip = ref({ text: "", updatedAt: 0, from: "" });
  /* 关闭同步时清掉服务端共享槽(见 setClipSyncEnabled); 服务不可达时静默失败,
     下次开启前用户仍可从设置页再次关闭触发 */
  function clearSharedClipSlot() {
    if (serviceDown() || (isDesktop && !apiBase.value)) return;
    apiFetch(apiBase.value + API.clipboard, { method: "DELETE" })
      .then((r) => {
        if (r && r.ok) sharedClip.value = { text: "", updatedAt: 0, from: "" };
      })
      .catch(() => {});
  }
  const sharedClipLoading = ref(false);
  const sharedClipSaving = ref(false);
  let sharedClipLoadSeq = 0;
  async function loadSharedClip() {
    if ((isDesktop && !apiBase.value) || serviceDown()) return;
    if (sharedClipLoading.value) return;
    const epoch = sessionEpoch();   // 切换电脑后旧服务的剪贴板不得落到新会话
    const seq = ++sharedClipLoadSeq;
    sharedClipLoading.value = true;
    try {
      const r = await apiFetch(apiBase.value + API.clipboard);
      if (!r.ok) return;
      const d = await r.json();
      if (seq !== sharedClipLoadSeq || epoch !== sessionEpoch()) return;
      const updatedAt = Number(d.updatedAt) || 0;
      // 两次 WS/1.5s 兜底并发时，旧响应可能后到；updatedAt 更旧的内容不能覆盖新剪贴板。
      if (updatedAt && updatedAt < (Number(sharedClip.value.updatedAt) || 0)) return;
      sharedClip.value = {
        text: typeof d.text === "string" ? d.text : "",
        updatedAt,
        from: typeof d.from === "string" ? d.from : "",
      };
      return sharedClip.value;
    } catch (e) { diagTick("app:catch", e); } finally {
      if (seq === sharedClipLoadSeq) sharedClipLoading.value = false;
    }
  }
  /* 只同步文本: 本机服务共享槽 <-> 本机系统剪贴板。
     默认值按端(2026-12-09 用户决策): 浏览器与手机 App 默认开(粘贴即回传、对端改动即写入),
     桌面壳默认关(CC设置 显式开启)。浏览器端暂无开关 UI —— 如需关闭请清除浏览器站点数据
     中的 wft-clip-sync(写 "0" 即关)。 */
  /* 本地预检: 返回拒绝原因("" = 可发布)。长度用中断计数(最多 20001 次),
     避免 Array.from 对百万级文本构造整个字符数组(第二轮深检 P2)。 */
  function clipRejectReason(val) {
    if (/[\u0000\u0001]/.test(val)) return "control";
    let n = 0;
    for (const _ of val) { if (++n > 20000) return "too-long"; }
    return "";
  }
  async function publishSharedClip(text, silent = false) {
    // 所有发布入口的统一闸门: 自动同步关闭时, 右键粘贴/＋粘贴/内联粘贴都只能
    // 填输入框, 不能把用户未发送的剪贴板内容写进局域网共享槽。
    if (!clipSyncEnabled.value) return false;
    // 浏览器端 apiBase 恒为空(用相对路径), 门控只对桌面壳生效 —— 否则浏览器
    // '粘贴即回传'整段失效(第二轮深检 P2)
    if (serviceDown() || (isDesktop && !apiBase.value)) return false;
    const val = typeof text === "string" ? text : "";
    if (!val.trim()) { if (!silent) showToast("剪贴板为空", "error"); return false; }
    const reason = clipRejectReason(val);
    if (reason) {
      if (!silent) showToast(reason === "too-long" ? "剪贴板内容超过 20000 字，未同步" : "剪贴板含控制字符，未同步", "error", { ms: 4000 });
      return false;
    }
    if (sharedClipSaving.value) return false;
    sharedClipSaving.value = true;
    try {
      const r = await apiFetch(apiBase.value + API.clipboard, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ text: val, from: curNickOf().value }),
      });
      const d = await r.json().catch(() => ({}));
      if (!r.ok) throw new Error(d.error || "同步失败");
      // 服务端 2 万字上限截断: 必须告知, 否则另一端拿到半截内容毫不知情(审查 P3)
      if (d.truncated && !silent) showToast("剪贴板内容超过 20000 字，已截断同步", "error", { ms: 4000 });
      sharedClip.value = { text: val, updatedAt: Number(d.updatedAt) || Date.now() / 1000, from: curNickOf().value };
      return true;
    } catch (e) {
      if (!silent) showToast(e.message || "同步失败", "error");
      return false;
    } finally {
      sharedClipSaving.value = false;
    }
  }
  /* 粘贴事件: 浏览器/其他端长按粘贴时, 顺手把文本写回共享剪贴板(电脑可立即粘贴)。
     文件/图片仍走上传, 不参与文本同步。 */
  function publishPastedText(text, target) {
    // 自动同步关闭时, 粘贴只填充输入框, 不把用户未发送的内容写进局域网共享槽
    if (!clipSyncEnabled.value) return;
    const t = text;
    if (!t.trim() || !running.value || isQrPetWindow) return;
    // 只回传"在聊天输入框里粘贴"的文本 —— 全局 paste 监听会把配对码、昵称、
    // 日志搜索等输入框的粘贴也外发, 属于越权收集敏感输入。
    if (!target || !target.closest || !target.closest(".tx-input")) return;
    const prev = lastSentClip;
    lastSentClip = t;   // 抑制自己的回声
    publishSharedClip(t, true).then((ok) => {
      // 失败回退基线: 同内容下次粘贴可重试发布(终审 P3)
      if (!ok) lastSentClip = prev;
    });
  }
  /* 读取本机系统剪贴板: 桌面/移动壳走原生插件; 浏览器仅安全上下文可用;
     HTTP 局域网页面读不到时返回空串, 由调用方引导长按粘贴。 */
  async function readLocalClipboardText() {
    // 契约: 永远返回 string(读不到时空串) —— 调用方直接 .trim(), 插件返回形态变化
    // 或桥接被替换时不能让非字符串漏出去, 否则定时同步链会抛 TypeError。
    if (isDesktop) {
      try { const t = await readClipboardText(); if (typeof t === "string" && t) return t; } catch (_) { diagTick("app:catch", _); }
    }
    if (navigator.clipboard && window.isSecureContext) {
      try { const t = await navigator.clipboard.readText(); if (typeof t === "string" && t) return t; } catch (_) { diagTick("app:catch", _); }
    }
    return "";
  }

  /* ---------- 本机服务内剪贴板同步(仅桌面/手机 App 壳; 浏览器粘贴事件回传) ----------
     本机剪贴板变化 -> POST /api/clipboard；服务端变化 -> 写回本机系统剪贴板。
     默认按端(桌面关/手机与浏览器开)；检测 500ms、远端 1.5s 兜底；
     用 lastSent/lastApplied 抑制回声, 避免两端互相覆盖。 */
  let clipSyncTimer = null;
  let clipSyncReady = false;
  let clipSyncBusy = false;
  let clipSyncGen = 0;        // 每次 stop 自增: 迟到的 init await 不得复活同步
  let lastSentClip = "";
  let lastAppliedClip = "";
  let clipRemoteTick = 0;
  let pendingRemoteApply = false;
  let clipRejectNotified = false;   // 本会话首次"预检拒绝"提示一次, 防每 500ms 刷屏

  function stopClipboardSync() {
    clipSyncGen++;   // 让在途 init 的 await 返回后作废
    if (clipSyncTimer) clearInterval(clipSyncTimer);
    clipSyncTimer = null;
    clipSyncReady = false;
    clipSyncBusy = false;
    clipRemoteTick = 0;
    pendingRemoteApply = false;
  }
  async function initClipboardSync() {
    // 服务未就绪时不启动: 否则会在服务停止/端口未定时每 500ms 读系统剪贴板并把
    // 内容 POST 到 {port||1688}(端口可能被其他本地服务占用, 第二轮深检 P3)
    if (!isDesktop || isQrPetWindow || clipSyncTimer || !clipSyncEnabled.value) return;
    if (!running.value || !apiBase.value) return;
    const gen = clipSyncGen;
    await loadSharedClip();
    if (gen !== clipSyncGen || !clipSyncEnabled.value) return;
    const local = await readLocalClipboardText();
    // 首次连接只记基线: 不把服务端旧内容覆盖到本机, 也不把本机旧内容强行发布
    if (gen !== clipSyncGen || !clipSyncEnabled.value || clipSyncTimer) return;
    lastSentClip = local;
    lastAppliedClip = sharedClip.value.text || "";
    clipSyncReady = true;
    // 本机剪贴板变化只能轮询检测(系统无变化回调), 500ms 把检测延迟压到可感知阈值内;
    // 发布后服务端立即 WS 广播, 对端是事件驱动实时收到(不再是 1.5s 节奏)。
    clipSyncTimer = setInterval(syncClipboardTick, 500);
  }
  async function restartClipboardSync() {
    stopClipboardSync();
    lastSentClip = "";
    lastAppliedClip = "";
    if (clipSyncEnabled.value) await initClipboardSync();
  }
  async function applyRemoteClipboard() {
    if (!isDesktop || !clipSyncReady || !clipSyncEnabled.value) return;
    // 本地发布在途时不要套用远端快照: 否则刚发出去的新内容可能被旧响应覆盖。
    if (sharedClipSaving.value) return;
    // 页面隐藏(收进托盘/最小化/切后台)时不写系统剪贴板: 防止后台被远端静默注入。
    // 重新可见时由 visibilitychange 补一次, 用户在场并收到来源提示。
    if (document.visibilityState !== "visible") return;
    // 正在读/写本机剪贴板: 记住这次远端变化, 等当前操作结束后补写 ——
    // 直接 return 会丢掉 WS 事件, 表现为"手机发了但电脑剪贴板没变"。
    if (clipSyncBusy) { pendingRemoteApply = true; return; }
    const remote = sharedClip.value.text || "";
    if (!remote || remote === lastAppliedClip || remote === lastSentClip) return;
    clipSyncBusy = true;
    try {
      await writeClipboardText(remote);
      lastAppliedClip = remote;
      showToast(`已从 ${sharedClip.value.from || "另一台设备"} 同步剪贴板`, "success");
    } catch (e) {
      // 写权限/系统拒绝: 静默, 下一次 WS/轮询再试
    } finally {
      clipSyncBusy = false;
      if (pendingRemoteApply) {
        pendingRemoteApply = false;
        // 让出一帧再补写, 避免和刚落定的本机读取/发布打架
        setTimeout(() => { applyRemoteClipboard(); }, 0);
      }
    }
  }
  /* 页面重新可见: 以当前系统剪贴板作为重放基线 —— 隐藏期间复制的内容不补发(安全基线),
     并立即补做一次远端写入(隐藏期间的可视性守卫跳过了 WS 触发的写系统剪贴板)。 */
  function onVisibilityResume() {
    if (!isDesktop || isQrPetWindow || !clipSyncEnabled.value) return;
    readLocalClipboardText().then((t) => {
      lastSentClip = t || "";
      applyRemoteClipboard();
    }).catch(() => {});
  }

  async function syncClipboardTick() {
    if (!isDesktop || !clipSyncReady || clipSyncBusy || !clipSyncEnabled.value) return;
    if (!running.value || !apiBase.value) return;   // 服务停止期间不读不发布
    // 页面不可见时不读取/发布本机剪贴板: 避免托盘/最小化期间复制的敏感内容被自动共享
    if (document.visibilityState !== "visible") return;
    // 每 ~1.5s 兜底拉一次服务端(3 × 500ms): WS 断线时仍能收到另一端的变化
    if (++clipRemoteTick >= 3) {
      clipRemoteTick = 0;
      await loadSharedClip();
      await applyRemoteClipboard();
    }
    const local = await readLocalClipboardText();
    if (!local.trim() || local === lastSentClip || local === lastAppliedClip || local === sharedClip.value.text) return;
    const prev = lastSentClip;
    lastSentClip = local;   // 先置位: 自己的 POST 回声不能被当成远端变化
    clipSyncBusy = true;
    try {
      const ok = await publishSharedClip(local, true);
      if (!ok) {
        // 本地预检拒绝 = 终态(同一内容重试永远不会成功): 保持 lastSentClip=local,
        // 否则每 500ms 全量重读+重试永不停止(手机默认开时持续耗电, 第二轮深检 P2)。
        if (clipRejectReason(local)) {
          if (!clipRejectNotified) {
            clipRejectNotified = true;
            showToast("剪贴板内容过长或含控制字符，已跳过同步", "error", { ms: 4000 });
          }
          return;   // lastSentClip 保持 local
        }
        lastSentClip = prev;   // 网络等瞬时失败: 回退基线, 下一拍重试
      }
    } finally {
      clipSyncBusy = false;
    }
  }

  return {
    clipSyncEnabled, setClipSyncEnabled, toggleClipSync,
    sharedClip, clearSharedClipSlot, sharedClipLoading, sharedClipSaving,
    loadSharedClip, publishSharedClip, publishPastedText, readLocalClipboardText,
    stopClipboardSync, initClipboardSync, restartClipboardSync, applyRemoteClipboard,
    onVisibilityResume,
  };
}
