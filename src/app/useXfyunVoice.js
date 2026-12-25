// 语音听写(实时转写大模型版)客户端: 麦克风 16k PCM 采集 → 本机服务 /api/voice/iat → 讯飞 → 结果回填输入框。
// 服务端(server/voice.rs)持凭证并签名, 前端不接触密钥。未配置(/api/voice/status configured=false)
// 时由调用方回落 Web Speech —— 本模块只负责讯飞链路本身。
// 端点契约: 地址一律由宿主拼装(apiBase + wsEndpoint), 壳内 origin 不是服务端口(项目约定)。
// 结果帧(大模型版): {"msg_type":"result","data":{"cn":{"st":{"type":"0|1","rt":[{"ws":[{"cw":[{"w":..}]}]}]}},"ls":末帧}}。
// 状态机: idle → starting → listening → draining(仅接收文字) → idle。
import { ref } from "vue";

export function useXfyunVoice({
  apiFetch, apiBase, voiceWsUrl, chatInput, cfg, diagTick, listening, onCleanup,
} = {}) {
  // listening: 调用方的语音态 ref(按钮脉冲/UI 复用同一状态)
  const xfyunListening = listening || ref(false);
  let ws = null;
  let audioCtx = null;
  let micStream = null;
  let source = null;
  let processor = null;
  let sessionBase = "";   // 会话开始时的输入框内容: 结果只替换本次听写的尾段
  let lastTail = "";      // 上次写入的听写尾段(检测用户在两次结果间是否手动编辑)
  let committed = "";     // 已确定的句子(讯飞 type "0")
  let interim = "";       // 中间结果(讯飞 type "1", 随流式刷新)
  let configuredCache = null;   // null=未知(网络失败不缓存, 允许下次点击重试); true/false=确定
  let starting = false;         // CLICK→onopen 窗口期互斥(双击防重)
  let disposed = false;
  let cleanupRegistered = false;   // onCleanup 只注册一次(见 start 内)
  let stopSent = false;            // 已停止采集，等待服务端的收尾结果
  let sessionGen = 0;              // 会话代际: stop/dispose 自增, 作废在途 start 的 await
  let drainTimer = null;
  let onSessionFinished = null;

  async function available() {
    if (configuredCache !== null) return configuredCache;
    try {
      const r = await apiFetch(`${apiBase.value}/api/voice/status`);
      if (!r.ok) { diagTick?.("app:xfyun-status", `http ${r.status}`); return false; }   // 网络失败不缓存
      const d = await r.json();
      // 只缓存 true: false 可能因凭证尚未配置, 改动 ~/.ccflash-cloud.json 后
      // 用户期望下次点击即生效(第二轮深检 P3)
      if (d.configured) configuredCache = true;
    } catch (e) {
      diagTick?.("app:xfyun-status", e);
      return false;   // 瞬时失败(服务未就绪/断网)不缓存, 下次点击重试
    }
    return configuredCache;
  }

  function floatToInt16(f32) {
    const i16 = new Int16Array(f32.length);
    for (let i = 0; i < f32.length; i++) {
      const s = Math.max(-1, Math.min(1, f32[i]));
      i16[i] = s < 0 ? s * 0x8000 : s * 0x7fff;
    }
    return i16;
  }

  function releaseMedia() {
    if (processor) processor.onaudioprocess = null;
    try { processor?.disconnect(); } catch (_) {}
    try { source?.disconnect(); } catch (_) {}
    try { micStream?.getTracks().forEach((t) => t.stop()); } catch (_) {}
    try { audioCtx?.close()?.catch(() => {}); } catch (_) {}
    processor = null; source = null; micStream = null; audioCtx = null;
  }

  function teardown() {
    sessionGen++;
    starting = false;
    clearTimeout(drainTimer);
    drainTimer = null;
    onSessionFinished = null;
    releaseMedia();
    const socket = ws;
    ws = null;
    try { socket?.close(); } catch (_) {}
    if (typeof window !== "undefined") window.removeEventListener("pagehide", teardown);
    committed = ""; interim = ""; lastTail = "";
    xfyunListening.value = false;
  }

  function finish(...outcome) {
    const notify = onSessionFinished;
    teardown();
    if (outcome.length) notify?.(...outcome);
  }

  function applyText() {
    const tail = committed + interim;
    // 用户在两次结果间手动编辑过(整体 ≠ 上次写入): 以当前内容重定起点, 不吞用户编辑
    if (lastTail && chatInput.value !== sessionBase + lastTail) {
      const cur = chatInput.value;
      sessionBase = cur.endsWith(lastTail) ? cur.slice(0, cur.length - lastTail.length) : cur;
    }
    lastTail = tail;
    chatInput.value = (sessionBase + tail).slice(0, cfg.value.msgMax);
  }

  async function start({ onText = () => {}, onFinished = () => {} } = {}) {
    if (disposed || starting || xfyunListening.value ||
        (typeof document !== "undefined" && document.visibilityState === "hidden")) return;
    if (ws) teardown();   // 开始新听写时放弃上一轮尚未收到的尾帧
    starting = true;
    stopSent = false;
    onSessionFinished = onFinished;
    // 会话代际: getUserMedia/建连 await 期间用户切页/停止/卸载必须能取消,
    // 否则授权弹窗期离开后麦克风仍被打开并上传讯飞(隐私+计费, 第二轮深检 P2)
    const gen = ++sessionGen;
    if (onCleanup && !cleanupRegistered) {
      cleanupRegistered = true;
      onCleanup(dispose);
    }
    if (typeof window !== "undefined") window.addEventListener("pagehide", teardown);
    // 授权或握手期间也显示活动态，允许用户再次点击停止。
    xfyunListening.value = true;
    let stream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true } });
    } catch (e) {
      if (gen !== sessionGen) return;
      diagTick?.("app:xfyun-mic", e);
      // 分档: 非安全上下文(http://IP)浏览器不提供麦克风 ≠ 权限拒绝, 提示语可操作化
      const insecure = typeof window !== "undefined" && window.isSecureContext === false;
      finish(insecure ? "insecure" : "mic_denied");
      return;
    }
    // await 回来先复查: 期间已被 stop/dispose 则丢弃本会话并立即关麦
    if (gen !== sessionGen) {
      try { stream.getTracks().forEach((t) => t.stop()); } catch (_) { /* 尽力 */ }
      return;
    }
    micStream = stream;
    sessionBase = chatInput.value; committed = ""; interim = ""; lastTail = "";
    const url = voiceWsUrl ? voiceWsUrl() : null;
    if (!url) { finish("no_url"); return; }
    try {
      ws = new WebSocket(url);
    } catch (e) {
      // URL 非法/环境拒绝: 先释放已打开的麦克风, 否则常亮且无法恢复(第二轮深检 P3)
      finish("error");
      return;
    }
    const socket = ws;
    socket.binaryType = "arraybuffer";
    socket.onopen = () => {
      if (socket !== ws || stopSent) return;
      starting = false;
      // 16k 采样率由 AudioContext 保证(浏览器重采样), PCM 16bit 小端二进制帧上行
      try {
        audioCtx = new AudioContext({ sampleRate: 16000 });
        // WKWebView/部分移动浏览器会以 suspended 状态创建: 不 resume 则 onaudioprocess
        // 永不产出帧, 表现为"开始听写后一直没有字"(iOS 壳待真机核验项)
        if (audioCtx.state === "suspended" && audioCtx.resume) {
          audioCtx.resume().catch(() => {});
        }
        source = audioCtx.createMediaStreamSource(micStream);
        processor = audioCtx.createScriptProcessor(4096, 1, 1);
        processor.onaudioprocess = (e) => {
          if (socket === ws && !stopSent && socket.readyState === WebSocket.OPEN) {
            socket.send(floatToInt16(e.inputBuffer.getChannelData(0)).buffer);
          }
        };
        source.connect(processor);
        processor.connect(audioCtx.destination);
      } catch (e) {
        // 平台不支持 16k AudioContext/createScriptProcessor(构造与创建均在内):
        // 收尾并明确报错, 否则麦克风与 ws 泄漏(第二轮深检 P3)
        diagTick?.("app:xfyun-audio", e);
        finish("error");
        return;
      }
      onText(committed + interim);
    };
    socket.onmessage = (e) => {
      // 事件必须来自本会话 socket: 旧 socket 的迟到帧不得收尾新会话(第二轮终局 P3)
      if (socket !== ws) return;
      let m;
      try { m = JSON.parse(e.data); } catch (_) { return; }
      // Stop 只停止采集，不代表服务端已完成识别；收尾失败仍要提示。
      if (m.type === "error") {
        finish("error", m.message || "");
        return;
      }
      if (m.type === "end") {
        if (m.reason === "done" || (stopSent && m.reason === "no_audio")) finish();
        else finish("closed");
        return;
      }
      if (m.msg_type === "result") {
        // 大模型版结果: data.cn.st.rt[].ws[].cw[].w 拼当前句; st.type "0"=句确定 "1"=中间
        let seg = "";
        const rts = m.data && m.data.cn && m.data.cn.st && m.data.cn.st.rt;
        if (Array.isArray(rts)) {
          for (const rt of rts) {
            const wsArr = (rt && rt.ws) || [];
            for (const w of wsArr) {
              const cws = (w && w.cw) || [];
              for (const c of cws) if (c.w) seg += c.w;
            }
          }
        }
        const stType = m.data && m.data.cn && m.data.cn.st && m.data.cn.st.type;
        if (stType === "0") { committed += seg; interim = ""; }
        else { interim = seg; }
        applyText();
        onText(committed + interim);
      }
    };
    socket.onerror = () => { if (socket === ws) diagTick?.("app:xfyun-ws", "ws error"); };
    socket.onclose = () => {
      if (socket === ws) finish("closed");
    };
  }

  function stop() {
    if (stopSent) return;
    stopSent = true;
    releaseMedia();
    const socket = ws;
    if (starting || !socket) {
      teardown();   // 作废在途授权/握手，不等待服务端结果
      return;
    }
    if (socket.readyState !== WebSocket.OPEN) { finish("closed"); return; }
    try { socket.send("stop"); } catch (_) { finish("closed"); return; }
    drainTimer = setTimeout(() => {
      if (socket === ws) finish("error", "等待语音识别结果超时，已保留识别文字");
    }, 8000);
    xfyunListening.value = false;
  }

  function dispose() { disposed = true; teardown(); }

  return { xfyunListening, available, start, stop, dispose };
}
