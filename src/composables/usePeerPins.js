// 对方配对码 composable: 按 endpoint 记住对方访问码、弹框验证、请求带 X-Access-Pin。
// 依赖经参数注入(验证函数/Toast), 不依赖组件作用域。

import { ref } from "vue";
import { peerPolicy } from "../peer-send.js";

export function usePeerPins({ diagTick, showToast, verifyDestination, peerBase }) {
  const PEER_PINS_KEY = "wft-peer-pins";
  const peerPins = ref((() => {
    try { return JSON.parse(localStorage.getItem(PEER_PINS_KEY) || "{}") || {}; } catch (e) { return {}; }
  })());
  const pinDialogDevice = ref(null);
  const pinDialogValue = ref("");
  function promptPeerPin(p) {
    pinDialogDevice.value = p;
    pinDialogValue.value = peerPins.value[peerKey(p)] || "";
  }
  async function savePeerPinDialog() {
    const p = pinDialogDevice.value;
    if (!p || pinChecking.value) return;
    const pin = pinDialogValue.value.trim();
    if (!pin) {
      savePeerPin(p, "");
      pinDialogDevice.value = null;
      showToast("已清除配对码");
      return;
    }
    pinChecking.value = true;
    const res = await verifyPeerPin(p, pin);
    pinChecking.value = false;
    if (res === "invalid") { showToast("配对码不正确，请重新输入", "error"); return; }
    if (res === "locked") { showToast("尝试过于频繁，请稍后再试", "error"); return; }
    if (res !== "ok") { showToast("无法验证目标设备，未保存配对码", "error"); return; }
    savePeerPin(p, pin);
    pinDialogDevice.value = null;
    showToast("配对码已验证并保存");
  }
  function peerKey(p) { return p && p.id ? `id:${p.id}` : `${p?.ip}:${p?.port}`; }
  function savePeerPin(p, pin) {
    if (!p) return;
    const k = peerKey(p);
    const next = { ...peerPins.value };
    if (pin) next[k] = pin; else delete next[k];
    peerPins.value = next;
    try { localStorage.setItem(PEER_PINS_KEY, JSON.stringify(next)); } catch (e) { diagTick("app:catch", e); }
  }
  const pinChecking = ref(false);
  // 保存前先向对方验证配对码: 直达设备的 API 都走访问码中间件, /api/devices 最轻量。
  async function verifyPeerPin(p, pin) {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 8000);
    try {
      await verifyDestination(p, ctl.signal);
      const r = await fetch(peerBase(p) + "/api/devices", {
        ...peerPolicy, headers: { "X-Access-Pin": pin, "X-Receiver-Id": p.id },
        signal: ctl.signal,
      });
      if (r.status === 401) return "invalid";
      if (r.status === 429) return "locked";
      return r.ok && Array.isArray((await r.json()).devices) ? "ok" : "unreachable";
    } catch (e) {
      return "unreachable";
    } finally { clearTimeout(timer); }
  }
  function peerPinOf(p) { return (peerPins.value[peerKey(p)] || "").trim(); }
  return {
    peerPins, pinDialogDevice, pinDialogValue, promptPeerPin, savePeerPinDialog,
    peerKey, savePeerPin, pinChecking, verifyPeerPin, peerPinOf,
  };
}
