// 语音听写(实时转写大模型版)客户端: 麦克风 16k PCM 采集 → 本机服务 /api/voice/iat → 讯飞 → 结果回填输入框。
// 服务端(server/voice.rs)持凭证并签名, 前端不接触密钥。未配置(/api/voice/status configured=false)
// 时由调用方回落 Web Speech —— 本模块只负责讯飞链路本身。
// 端点契约: 地址一律由宿主拼装(apiBase + wsEndpoint), 壳内 origin 不是服务端口(项目约定)。
// 结果帧(大模型版): {"msg_type":"result","data":{"cn":{"st":{"type":"0|1","rt":[{"ws":[{"cw":[{"w":..}]}]}]}},"ls":末帧}}。
// 状态机: idle → starting(CLICK 到 onopen) → listening → done;starting 期间再点忽略,listening 期间再点 = 停止。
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
  let stopSent = false;            // 区分「用户主动停止」与「服务端异常关闭」
  let sessionGen = 0;              // 会话代际: stop/dispose 自增, 作废在途 start 的 await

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

  function teardown() {
    starting = false;
    try { processor && processor.disconnect(); } catch (_) {}
    try { source && source.disconnect(); } catch (_) {}
    try { micStream && micStream.getTracks().forEach((t) => t.stop()); } catch (_) {}
    try { audioCtx && audioCtx.close(); } catch (_) {}
    if (ws) { try { ws.close(); } catch (_) {} }
    ws = null; processor = null; source = null; micStream = null; audioCtx = null;
    committed = ""; interim = ""; lastTail = "";
    xfyunListening.value = false;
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
    if (disposed || starting || xfyunListening.value) return;   // 状态机互斥(双击防重)
    starting = true;
    stopSent = false;   // 新会话重置: 上一次的主动停止不影响本次的异常关闭判定
    // 会话代际: getUserMedia/建连 await 期间用户切页/停止/卸载必须能取消,
    // 否则授权弹窗期离开后麦克风仍被打开并上传讯飞(隐私+计费, 第二轮深检 P2)
    const gen = ++sessionGen;
    try {
      micStream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true } });
    } catch (e) {
      starting = false;
      diagTick?.("app:xfyun-mic", e);
      // 分档: 非安全上下文(http://IP)浏览器不提供麦克风 ≠ 权限拒绝, 提示语可操作化
      const insecure = typeof window !== "undefined" && window.isSecureContext === false;
      onFinished(insecure ? "insecure" : "mic_denied");
      return;
    }
    // await 回来先复查: 期间已被 stop/dispose 则丢弃本会话并立即关麦
    if (disposed || stopSent || gen !== sessionGen) {
      try { micStream && micStream.getTracks().forEach((t) => t.stop()); } catch (_) { /* 尽力 */ }
      micStream = null;
      starting = false;
      return;
    }
    sessionBase = chatInput.value; committed = ""; interim = ""; lastTail = "";
    const url = voiceWsUrl ? voiceWsUrl() : null;
    if (!url) { teardown(); onFinished("no_url"); return; }
    try {
      ws = new WebSocket(url);
    } catch (e) {
      // URL 非法/环境拒绝: 先释放已打开的麦克风, 否则常亮且无法恢复(第二轮深检 P3)
      teardown();
      onFinished("error");
      return;
    }
    ws.binaryType = "arraybuffer";
    ws.onopen = () => {
      if (gen !== sessionGen) { teardown(); return; }   // 已被 stop/dispose 作废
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
      } catch (e) {
        // 平台不支持 16k AudioContext/createScriptProcessor(构造与创建均在内):
        // 收尾并明确报错, 否则麦克风与 ws 泄漏(第二轮深检 P3)
        diagTick?.("app:xfyun-audio", e);
        teardown();
        onFinished("error");
        return;
      }
      processor.onaudioprocess = (e) => {
        if (ws && ws.readyState === WebSocket.OPEN) {
          ws.send(floatToInt16(e.inputBuffer.getChannelData(0)).buffer);
        }
      };
      source.connect(processor);
      processor.connect(audioCtx.destination);   // ScriptProcessor 必须连到目的地才会驱动
      xfyunListening.value = true;
      onText(committed + interim);
    };
    ws.onmessage = (e) => {
      // 事件必须来自本会话 socket: 旧 socket 的迟到帧不得收尾新会话(第二轮终局 P3)
      if (e.target !== ws) return;
      let m;
      try { m = JSON.parse(e.data); } catch (_) { return; }
      // 服务端控制帧: 鉴权/额度/网络失败(连接讯飞失败等) → 明确提示而非静默停止;
      // 收尾帧 end → 区分主动停止(静默)与服务端异常关闭(提示中断)。
      if (m.type === "error") {
        teardown();
        onFinished("error", m.message || "");
        return;
      }
      if (m.type === "end") {
        // reason=done = 讯飞正常说完(服务端在 data.ls 后显式发送), 不算中断;
        // 其余(xf_closed/read_err/stream_end)才是异常关闭
        const normal = stopSent || m.reason === "done";
        teardown();
        if (!normal) onFinished("closed");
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
    ws.onerror = () => { diagTick?.("app:xfyun-ws", "ws error"); };
    ws.onclose = () => {
      if (gen !== sessionGen) return;   // 旧会话的迟到事件不打扰新会话(第二轮深检 P3)
      // 任何关闭都收尾并通知(修"握手失败静默失败+麦克风泄漏")
      // 用户主动停止(stopSent)不算异常; 正常说完已由 end(done) 收尾(teardown 后必为 false)
      const wasActive = (starting || xfyunListening.value) && !stopSent;
      teardown();
      if (wasActive) onFinished("closed");
    };
    if (onCleanup && !cleanupRegistered) {
      // 只注册一次: start() 可多次发生, 重复追加会让清理闭包数组无界增长(teardown 幂等, 仅浪费)
      cleanupRegistered = true;
      onCleanup(() => teardown());   // 卸载/HMR 时回收麦克风与连接
    }
  }

  function stop() {
    stopSent = true;
    sessionGen++;   // 作废在途 start(其 await 返回后复查代际并丢弃)
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send("stop");
      // 兜底超时: 讯飞 TCP 挂死不回 end 帧时, 8s 后强制收尾释放麦克风与连接
      // (服务端音频帧 try_send 丢弃策略下空闲闸失效, 此兜底不可省)
      setTimeout(() => {
        if (stopSent && (ws || micStream || audioCtx)) teardown();
      }, 8000);
      return;
    }
    teardown();   // CONNECTING/失败态直接收尾(修"starting 期点停止"的泄漏与卡死)
  }

  function dispose() { disposed = true; teardown(); }

  return { xfyunListening, available, start, stop, dispose };
}
