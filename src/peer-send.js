export const peerPolicy = { credentials: "omit", redirect: "error", cache: "no-store", referrerPolicy: "no-referrer" };
// 对端发现协议版本比本端新: 新字段/语义可能不可用, 投递前拦截并提示升级(审计 P2-5)。
// 旧版本(v 缺省 0)与同版本放行 —— 向后兼容。
import { PROTO_VERSION } from "./config.js";
export const newerPeerError = "对端 CC Flash 版本较新，请先升级本端后再发送";
export const identityError = "目标已更改、离线或不支持身份校验，请重新发现设备";

export function discoveredPeer(devices, selected, byAddress = false) {
  const sameAddress = p => p.ip === selected.ip && p.port === selected.port;
  const matches = Array.isArray(devices) ? devices.filter(p => p &&
    (byAddress ? sameAddress(p) : p.id === selected.id)) : [];
  const [p] = matches;
  if (matches.length !== 1 || p.online !== true || !sameAddress(p) ||
      devices.some(other => other !== p && other?.online && sameAddress(other)) ||
      typeof p.id !== "string" || !/^[\w-]{1,64}$/.test(p.id)) throw new Error(identityError);
  return p;
}

// A target's PIN refusal, timeout or disappearance never consumes later targets.
export async function deliverPeers(targets, deliver) {
  const result = { sent: [], failed: [], skipped: [] };
  for (const p of targets) result[await deliver(p)].push(p);
  return result;
}

export async function checkReceiver(base, id, signal, request = fetch) {
  const r = await request(base + "/api/receiver-check", {
    ...peerPolicy, headers: { "X-Receiver-Id": id }, signal,
  });
  const data = await r.json().catch(() => null);
  if (r.status !== 200 || data?.receiverId !== id) throw new Error(identityError);
  const peerV = Number(data?.v) || 0;
  if (peerV > PROTO_VERSION) {
    throw Object.assign(new Error(newerPeerError), { newerPeer: true });
  }
}

export function fileReceipt(data, bytes, status = false, legacyTolerant = false) {
  const name = status ? data?.name : data?.final;
  // publicationVerified 默认硬性要求为 true(新版接收端 done:true 必带, 对象身份已核实)。
  // legacyTolerant 仅用于附近设备直发的回执查询: 旧版接收端(≤1.3.3.1)的 done:true
  // 不带该字段但已自带 stat 校验 —— 字段缺失时接受, 字段存在但 false 仍拒绝,
  // 否则新版直发端对旧接收端的回执核对永久失败、重试产生 (1) 重复文件
  // (2026-12-24 深检 P1-5)。本机上传链路不走此容忍(verifyReceiptRun 在前)。
  const verified = !status || data.publicationVerified === true ||
    (legacyTolerant && data.publicationVerified === undefined);
  if (data?.ok !== true || (status && (data.done !== true || !verified)) || !Number.isSafeInteger(bytes) ||
      bytes < 0 || data.size !== bytes || typeof name !== "string" ||
      /[\\:\x00-\x1f\x7f]/.test(name) || name.split("/").some(s => !s.trim() || s === "." || s === "..")) {
    throw new Error("对方未确认最终文件名和字节数");
  }
  return name;
}

export function uploadStatusReceipt(data, bytes, legacyTolerant = false) {
  if (data?.ok === true && data.done === false && data.unconfirmed !== true) return null;
  return fileReceipt(data, bytes, true, legacyTolerant);
}

// XHR supplies real upload progress but cannot disable redirects. Give just this
// request its own document policy; a 307/308 cannot replay it to another peer.
export function uploadPeerFile(base, path, headers, file, signal, onAttempt) {
  return new Promise((resolve, reject) => {
    const origin = new URL(base).origin;
    const frame = document.createElement("iframe");
    frame.hidden = true;
    let xhr, timer, settled = false;
    const finish = (error, value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", cancel);
      frame.remove();
      error ? reject(error) : resolve(value);
    };
    const stop = reason => {
      if (xhr) { xhr.onabort = null; xhr.abort(); }
      finish(new Error(reason));
    };
    const cancel = () => stop("aborted");
    const progress = () => {
      clearTimeout(timer);
      timer = setTimeout(() => stop("timeout"), 125000);
    };
    try {
      if (signal?.aborted) return cancel();
      document.body.append(frame);
      const doc = frame.contentDocument;
      const meta = doc.createElement("meta");
      meta.httpEquiv = "Content-Security-Policy";
      meta.content = `connect-src ${origin}`;
      doc.head.append(meta);
      xhr = new frame.contentWindow.XMLHttpRequest();
      xhr.open("POST", origin + path);
      xhr.withCredentials = false;
      for (const [k, v] of Object.entries(headers)) xhr.setRequestHeader(k, v);
      let loaded = 0;
      xhr.upload.onprogress = e => {
        if (e.loaded > loaded) { loaded = e.loaded; progress(); }
      };
      xhr.onerror = () => finish(new Error("network"));
      xhr.onabort = () => finish(new Error("aborted"));
      xhr.onload = () => {
        if (xhr.responseURL !== origin + path) return finish(new Error("对方上传接口发生跳转"));
        let data;
        try { data = JSON.parse(xhr.responseText); } catch (_) {}
        if (xhr.status !== 200) return finish(Object.assign(new Error(String(xhr.status)), { serverError: data?.error }));
        try { finish(null, fileReceipt(data, file.size)); } catch (e) { finish(e); }
      };
      signal?.addEventListener("abort", cancel, { once: true });
      progress();
      onAttempt();
      xhr.send(file);
    } catch (e) { finish(e); }
  });
}
