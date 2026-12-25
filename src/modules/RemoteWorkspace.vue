<script>
// The workspace can unmount while native IPC is still opening the window.
let controllerWindowOpening = false;
</script>

<script setup>
import { computed, nextTick, onMounted, onUnmounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { writeText as writeClipboardText } from "@tauri-apps/plugin-clipboard-manager";
import { diagTick } from "../diag.js";

const props = defineProps({
  serviceRunning: { type: Boolean, default: false },
  previewRemote: { type: Boolean, default: false },
  deviceName: { type: String, default: "" },
});
const emit = defineEmits(["toast", "go-service", "go-mirror"]);

const isTauri = "__TAURI_INTERNALS__" in window;
const previewMode = import.meta.env.DEV && props.previewRemote && !isTauri;
const screen = ref("home");
const navigationStack = ref([]);
const workspaceRoot = ref(null);
const loading = ref(true);
const refreshing = ref(false);
const busy = ref("");
// 分享引擎能力包缺失时(2026-12-25 功能触发口径): 页内弹确认框下载, 装完自动续做
const engineGate = ref(null); // { missing, totalBytes, checked, pending }
const engineGateBusy = ref(false);
async function ensureEnginePack(action) {
  if (!isTauri) { await action(); return; }
  let requirements = null;
  try {
    requirements = await call("phone_mirror_feature_components_cmd", { feature: "share-desktop" }, 8000);
  } catch (e) { await action(); return; }
  const missing = (requirements?.missing || []).filter(group => group.supported !== false);
  if (!requirements?.ok || !missing.length) { await action(); return; }
  engineGate.value = {
    missing,
    totalBytes: requirements.totalBytes || 0,
    checked: Object.fromEntries(missing.map(group => [group.id, true])),
    pending: action,
  };
}
async function confirmEngineGate() {
  const gate = engineGate.value;
  if (!gate || engineGateBusy.value) return;
  engineGateBusy.value = true;
  try {
    for (const group of gate.missing) {
      if (!gate.checked[group.id]) continue;
      const downloaded = await call("phone_mirror_component_download_cmd", { id: group.id }, 600000);
      if (!downloaded?.ok) throw new Error(downloaded?.error || "组件下载失败");
    }
    engineGate.value = null;
    await gate.pending();
  } catch (error) {
    toast(`组件下载失败：${error?.message || error}。可重试或取消。`, "error", 6000);
  } finally {
    engineGateBusy.value = false;
  }
}
const error = ref("");
const available = ref(true);
const session = ref(null);
const seenEndedSessionIds = new Set();
const identityInfo = ref({
  available: false,
  deviceId: "",
  publicKey: "",
  controlCode: "",
  keyProvider: "",
  trustedDevices: 0,
  trustRevision: 0,
  trustStoreAvailable: false,
  code: "",
  error: "",
});
const trustedDevices = ref([]);
const pairingCodeInput = ref("");
// 六格验证码呈现(样式层, 图11 参照): 逻辑输入仍是原单输入框(v-model 不变),
// 六格只渲染已输入字符 + 焦点框; 点击格群聚焦隐藏输入框
const codeInputEl = ref(null);
const codeFocused = ref(false);
const diagnostics = ref(null);
const networkBoundaryOpen = ref(false);
let pollTimer = 0;
let pollGeneration = 0;
let identityGeneration = 0;

const sessionStateView = computed(() => {
  const state = session.value?.state;
  const mediaReady = !!session.value?.capabilities?.media;
  switch (state) {
    case "waiting-approval":
      return {
        label: "正在连接",
        tone: "amber",
        summary: "正在建立控制通道",
        detail: "正在校验设备身份并启用输入",
      };
    case "view-only":
      return {
        label: "正在启用控制",
        tone: "amber",
        summary: "画面已连接 · 正在启用输入",
        detail: mediaReady ? "正在启用远程键盘和鼠标" : "正在建立加密画面",
      };
    case "control-requested":
      return {
        label: "正在启用控制",
        tone: "amber",
        summary: "正在建立输入通道",
        detail: "控制连接正在完成",
      };
    case "control-granted":
      return {
        label: "控制已授权",
        tone: "amber",
        summary: "控制已授权 · 正在启用输入",
        detail: "输入通道尚未启用，正在等待媒体能力就绪",
      };
    case "input-active":
      return {
        label: "控制中",
        tone: "mint",
        summary: "控制中 · 输入已启用",
        detail: "输入仅在当前控制授权和会话有效期内可用",
      };
    case "reconnecting":
      return {
        label: "正在恢复",
        tone: "amber",
        summary: "媒体连接中断，输入已释放",
        detail: "正在恢复连接，输入会在媒体就绪后按本次权限恢复",
      };
    case "suspended":
      return {
        label: "已暂停",
        tone: "amber",
        summary: "共享已暂停，输入已释放",
        detail: "画面和输入均已停止，恢复后按本次共享权限继续",
      };
    case "ended":
      return {
        label: "已安全结束",
        tone: "muted",
        summary: "共享已安全结束",
        detail: "输入和恢复凭证均已销毁",
      };
    default:
      return {
        label: "等待连接",
        tone: "muted",
        summary: "当前没有远程控制会话",
        detail: "输入另一台设备的连接码即可控制",
      };
  }
});
const stateTone = computed(() => sessionStateView.value.tone);
const stateText = computed(() => sessionStateView.value.label);
const hasActiveSession = computed(() => !!session.value && session.value.state !== "ended");
const currentViewer = computed(() => session.value?.viewer || null);
const metrics = computed(() => session.value?.metrics || {});
const firstFrameText = computed(() => {
  const width = metrics.value.firstFrameWidth || metrics.value.encodeWidth;
  const height = metrics.value.firstFrameHeight || metrics.value.encodeHeight;
  return width && height ? `${width} × ${height}` : "等待首帧";
});
const mediaPolicyText = computed(() => {
  const height = Number(metrics.value.targetHeight || 0);
  const fps = Number(metrics.value.targetFps || 0);
  const bitrate = Number(metrics.value.targetBitrateBps || 0);
  if (!height || !fps || !bitrate) return "等待会话";
  return `${height}p · ${fps} fps · ${(bitrate / 1_000_000).toFixed(1)} Mbps`;
});
const rttText = computed(() => {
  const value = Number(metrics.value.viewerRttMs || 0);
  return value > 0 ? `${value} ms` : "未测";
});
const bitrateText = computed(() => {
  const value = Number(
    metrics.value.viewerBitrateBps || metrics.value.targetBitrateBps || 0,
  );
  return value > 0 ? `${(value / 1_000_000).toFixed(1)} Mbps` : "等待反馈";
});
const fpsText = computed(() => {
  const value = Number(metrics.value.targetFps || 0);
  return value > 0 ? `${value} fps` : "等待反馈";
});
const serviceOnline = computed(() => props.serviceRunning || previewMode);
const identityStateText = computed(() => {
  if (identityInfo.value.available && identityInfo.value.trustStoreAvailable) {
    return "系统安全存储已启用";
  }
  if (identityInfo.value.available) return "设备身份可用，可信设备库不可用";
  if (identityInfo.value.code) return "设备身份不可用";
  return "尚未读取设备身份";
});
const identityHealthy = computed(() =>
  identityInfo.value.available && identityInfo.value.trustStoreAvailable);
const trustedDeviceCount = computed(() =>
  Number(identityInfo.value.trustedDevices ?? trustedDevices.value.length ?? 0));
const topTitle = computed(() => ({
  home: "远程设备",
  devices: "设备与网络",
  diagnostics: "诊断与设置",
})[screen.value] || "远程设备");
const topSubtitle = computed(() => {
  // 服务状态只保留右上角徽标一处; 副标题仅在没有状态徽标可表达时补操作指引
  if (screen.value === "home") return serviceOnline.value ? "" : "请先打开服务中心";
  return "连接状态、隐私与系统权限";
});
const topPillTone = computed(() => {
  if (screen.value === "home" && hasActiveSession.value) return stateTone.value;
  if (screen.value === "diagnostics" && session.value) return stateTone.value;
  return serviceOnline.value ? "mint" : "amber";
});
const topPillText = computed(() => {
  if (screen.value === "home") return serviceOnline.value ? "服务在线" : "服务未启动";
  if (screen.value === "diagnostics") return session.value ? stateText.value : "等待诊断";
  return "";
});
const sourceTitle = computed(() =>
  previewMode ? "MacBook Pro · 屏幕 1" : "本机屏幕");
const deviceRows = computed(() =>
  trustedDevices.value.map((device) => ({
    initials: (device.name || "设备").slice(0, 2).toUpperCase(),
    name: device.name || "未命名设备",
    detail: `${device.platform || "unknown"} · ${shortDeviceId(device.deviceId)}`,
    badge: device.controlTrusted ? "直接控制" : "需重新授权",
    device,
  })),
);
const connectionSummary = computed(() => sessionStateView.value.summary);

function syntheticSnapshot(state = "waiting-approval") {
  const now = Date.now();
  const viewer = state === "ended" ? null : {
    id: "vw_preview",
    name: state === "waiting-approval" ? "MacBook Pro · Chrome" : "Chrome 浏览器",
    platform: "macos",
    connectedAtMs: now - 12000,
    resumeExpiresInSec: 108,
    peer: "192.168.1.23",
  };
  const mediaReady = !["waiting-approval", "reconnecting", "suspended", "ended"].includes(state);
  const inputReady = state === "input-active";
  return {
    version: 5,
    sessionId: "sh_preview_v5",
    revision: state === "waiting-approval" ? 1 : 2,
    state,
    source: "screen",
    sourceLabel: "整块屏幕",
    sourceTarget: "display:1",
    permission: "control-requestable",
    createdAtMs: now - 18000,
    ticketExpiresInSec: state === "waiting-approval" ? 582 : null,
    safetyCode: state === "ended" ? null : "7C4A-91D2",
    viewer,
    requestId: state === "waiting-approval" ? "rq_preview_view" :
      state === "control-requested" ? "rq_preview_control" : null,
    requestKind: state === "waiting-approval" ? "view" :
      state === "control-requested" ? "control" : null,
    epoch: ["control-granted", "input-active"].includes(state) ? 3 : 1,
    pausedReason: state === "suspended" ? "paused" : null,
    endedReason: state === "ended" ? "host-ended" : null,
    capabilities: {
      view: !["waiting-approval", "ended"].includes(state),
      requestControl: state === "view-only",
      controlTrusted: true,
      input: inputReady,
      media: mediaReady,
      reason: mediaReady
        ? "端到端加密媒体已连接"
        : "等待宿主批准后建立加密媒体",
    },
    transport: {
      media: mediaReady ? "ready" : "unavailable",
      control: inputReady ? "ready" : "unavailable",
      path: "lan-direct",
    },
    metrics: {
      firstFrameWidth: mediaReady ? 2880 : null,
      firstFrameHeight: mediaReady ? 1800 : null,
      firstFrameElapsedMs: mediaReady ? 184 : null,
      encodedFrames: mediaReady ? 18420 : 0,
      encodedBytes: mediaReady ? 921400000 : 0,
      encodedKeyframes: mediaReady ? 34 : 0,
      encodeWidth: mediaReady ? 1280 : null,
      encodeHeight: mediaReady ? 720 : null,
      lastEncodeUs: mediaReady ? 11800 : null,
      targetBitrateBps: 2_500_000,
      targetFps: 15,
      targetWidth: 1280,
      targetHeight: 720,
      qualityProfile: "smooth",
      viewerFramesDecoded: mediaReady ? 18342 : 0,
      viewerFramesDropped: mediaReady ? 12 : 0,
      viewerQueueMs: mediaReady ? 8 : 0,
      viewerRttMs: mediaReady ? 24 : 0,
      viewerBitrateBps: mediaReady ? 2400000 : 0,
      telemetryAtMs: mediaReady ? now : null,
      sourceRevision: mediaReady ? "2880x1800:1" : null,
    },
  };
}

const previewSession = ref(null);
async function previewCall(command, args) {
  await new Promise((resolve) => setTimeout(resolve, 140));
  if (command === "share_status_cmd") {
    return {
      ok: true,
      available: true,
      serviceRunning: true,
      session: previewSession.value,
    };
  }
  if (command === "share_control_cmd") {
    const next = args.action === "pause" ? "suspended" :
      args.action === "resume" ? "view-only" :
      args.action === "end" || args.action === "emergency-stop" ? "ended" : "view-only";
    previewSession.value = syntheticSnapshot(next);
    return { ok: true, available: true, session: previewSession.value };
  }
  if (command === "share_diagnostics_cmd") {
    return {
      ok: true,
      available: true,
      build: "share-desktop/preview",
      protocolVersion: 5,
      controlTrusted: true,
      controlTrustReason: "预览环境",
      serviceRunning: true,
      mediaWorker: {
        connected: true,
        processConnected: true,
        mediaReady: !!previewSession.value?.capabilities?.media,
        capture: "ready",
        encode: "ready",
        webrtc: previewSession.value?.capabilities?.media ? "ready" : "unavailable",
        input: previewSession.value?.capabilities?.input ? "ready" : "unavailable",
        screenPermission: "granted",
        inputPermission: "granted",
      },
      stream: previewSession.value?.metrics || {},
      viewerTelemetry: previewSession.value?.metrics || {},
      session: previewSession.value,
      audit: [
        { atMs: Date.now() - 9000, sessionId: previewSession.value?.sessionId || "sh_preview_v5", action: "create", outcome: "ok", detail: "source=screen permission=control-requestable" },
        { atMs: Date.now() - 8000, sessionId: previewSession.value?.sessionId || "sh_preview_v5", action: "claim", outcome: "ok", detail: "viewer=macos" },
      ],
    };
  }
  if (command === "share_identity_status_cmd") {
    return {
      ok: true,
      available: true,
      identity: {
        available: true,
        schemaVersion: 1,
        deviceName: "dev-preview-host",
        deviceId: "dev_preview_identity_000000000",
        publicKey: "preview-public-key",
        controlCode: "482193",
        createdAtMs: Date.now() - 86400000,
        keyProvider: "os-keyring",
        trustedDevices: 2,
        trustRevision: 3,
        trustStoreAvailable: true,
      },
    };
  }
  if (command === "share_trusted_devices_cmd") {
    return {
      ok: true,
      available: true,
      revision: 3,
      activeCount: 2,
      devices: [
        {
          deviceId: "dev_preview_peer_mac_0000000",
          publicKey: "preview-peer-key",
          controlCode: "183204",
          name: "MacBook Pro",
          platform: "macos",
          addedAtMs: Date.now() - 7200000,
          lastSeenAtMs: Date.now() - 120000,
          revision: 2,
          viewTrusted: true,
          controlTrusted: false,
        },
        {
          deviceId: "dev_preview_peer_win_0000000",
          publicKey: "preview-peer-key-2",
          controlCode: "905771",
          name: "办公室 Windows",
          platform: "windows",
          addedAtMs: Date.now() - 172800000,
          lastSeenAtMs: Date.now() - 86400000,
          revision: 3,
          viewTrusted: true,
          controlTrusted: true,
        },
      ],
    };
  }
  if (command === "share_trusted_device_revoke_cmd") {
    trustedDevices.value = trustedDevices.value.filter(
      (device) => device.deviceId !== args.deviceId,
    );
    identityInfo.value.trustedDevices = trustedDevices.value.length;
    return {
      ok: true,
      available: true,
      activeCount: trustedDevices.value.length,
      devices: trustedDevices.value,
    };
  }
  if (command === "share_connect_code_cmd") {
    const device = {
      deviceId: "dev_preview_peer_win_0000000",
      publicKey: "preview-peer-key",
      controlCode: args.controlCode || "482193",
      name: "Studio PC",
      platform: "windows",
    };
    return {
      ok: true,
      available: true,
      state: "approved",
      requestId: "cx_preview_code_00000000000000000",
      shareUrl: `http://192.168.1.20:1688/share#t=${"C".repeat(43)}`,
      device,
    };
  }
  if (command === "share_trusted_device_connect_cmd") {
    return { ok: true, requestId: "cx_preview_trusted_000000000000" };
  }
  if (command === "share_connect_status_cmd") {
    return { ok: true, state: "approved", shareUrl: `http://192.168.1.20:1688/share#t=${"C".repeat(43)}` };
  }
  if (command === "share_open_controller_cmd") {
    return { ok: true, available: true };
  }
  return { ok: false, error: "未知预览命令" };
}

async function call(command, args = {}, timeoutMs = 6000) {
  if (previewMode) return previewCall(command, args);
  if (!isTauri) {
    return { ok: false, code: "desktop-only", error: "共享桌面仅在桌面应用中可用" };
  }
  let timer;
  try {
    return await Promise.race([
      invoke(command, args),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("操作超时，请确认应用仍在运行")), timeoutMs);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

function toast(message, type = "success", ms) {
  if (previewMode) return;
  emit("toast", message, type, ms ? { ms } : undefined);
}

async function confirmAction(message, title = "CC Flash") {
  if (isTauri) {
    try {
      const { confirm } = await import("@tauri-apps/plugin-dialog");
      return await confirm(message, {
        title,
        kind: "warning",
        okLabel: "确认",
        cancelLabel: "取消",
      });
    } catch (_) {
      return false;
    }
  }
  return window.confirm(message);
}

function navigateTo(next, { replace = false } = {}) {
  if (!next || next === screen.value) return;
  if (!replace) navigationStack.value.push(screen.value);
  screen.value = next;
  scrollWorkspaceTop();
}

function goBack() {
  screen.value = navigationStack.value.pop() || "home";
  scrollWorkspaceTop();
}

function resetNavigation(next = "home") {
  navigationStack.value = [];
  screen.value = next;
  scrollWorkspaceTop();
}

function scrollWorkspaceTop() {
  nextTick(() => {
    if (workspaceRoot.value) workspaceRoot.value.scrollTop = 0;
  });
}

function markEndedSessionSeen(sessionId) {
  if (!sessionId) return;
  seenEndedSessionIds.add(sessionId);
  if (seenEndedSessionIds.size > 32) {
    const oldest = seenEndedSessionIds.values().next().value;
    if (oldest) seenEndedSessionIds.delete(oldest);
  }
}

function acceptEndedSession(endedSession, { navigate = true } = {}) {
  const sessionId = endedSession?.sessionId || session.value?.sessionId;
  // 结束态会一直保留在宿主侧；只处理一次，避免 1.2s 轮询反复把页面踢回首页。
  markEndedSessionSeen(sessionId);
  diagnostics.value = null;
  session.value = null;
  networkBoundaryOpen.value = false;
  if (navigate) resetNavigation("home");
}

function consumeResult(result, fallback, { ignoreEnded = false } = {}) {
  if (!result || result.ok === false) {
    const message = result?.error || fallback;
    error.value = message;
    toast(message, "error", 4200);
    return false;
  }
  error.value = "";
  if (result.available === false) {
    available.value = false;
    return false;
  }
  if (result.session?.state === "ended" && !ignoreEnded) {
    acceptEndedSession(result.session);
    return true;
  }
  if (result.session !== undefined) {
    session.value = result.session;
  }
  return true;
}

async function refreshStatus(silent = false) {
  if (refreshing.value) return;
  refreshing.value = true;
  const generation = ++pollGeneration;
  try {
    const result = await call("share_status_cmd");
    if (generation !== pollGeneration) return;
    if (result?.available === false) {
      available.value = false;
      session.value = null;
      return;
    }
    available.value = true;
    if (result?.session?.state === "ended") {
      const sessionId = result.session.sessionId;
      if (seenEndedSessionIds.has(sessionId)) {
        session.value = null;
        return;
      }
      acceptEndedSession(result.session, {
        navigate: !["diagnostics", "devices"].includes(screen.value),
      });
      return;
    }
    session.value = result?.session || null;
    // 轮询成功即清错误横幅(遍4中): 否则一次瞬时失败后红色横幅永久驻留
    error.value = "";
  } catch (e) {
    if (!silent) {
      error.value = e?.message || String(e);
      toast(error.value, "error", 4200);
    }
  } finally {
    if (generation === pollGeneration) {
      refreshing.value = false;
      loading.value = false;
    }
  }
}

async function control(action) {
  if (!session.value?.sessionId || busy.value) return;
  busy.value = action;
  try {
    const result = await call("share_control_cmd", {
      sessionId: session.value.sessionId,
      action,
    });
    if (consumeResult(result, "共享操作失败")) {
      if (action === "end" || action === "emergency-stop") {
        diagnostics.value = null;
        toast("共享已结束，票据和恢复凭证已销毁");
      } else if (action === "pause") {
        toast("共享已暂停，控制已释放");
      } else if (action === "resume") {
        toast("共享已恢复，输入会在媒体就绪后自动重建");
      } else {
        toast("控制已撤销");
      }
    }
  } catch (e) {
    consumeResult({ ok: false, error: e?.message || String(e) }, "共享操作失败");
  } finally {
    busy.value = "";
  }
}

async function writeClipboard(text) {
  if (isTauri) {
    await writeClipboardText(text);
    return true;
  }
  if (navigator.clipboard && window.isSecureContext) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch (_) {
      // 回退到 execCommand，兼容非安全上下文的浏览器预览。
    }
  }
  try {
    const textarea = document.createElement("textarea");
    textarea.value = text;
    textarea.style.position = "fixed";
    textarea.style.opacity = "0";
    document.body.appendChild(textarea);
    textarea.select();
    const copied = document.execCommand("copy");
    textarea.remove();
    return copied;
  } catch (_) {
    return false;
  }
}


async function loadDiagnostics() {
  if (busy.value) return;
  busy.value = "diagnostics";
  try {
    const [result] = await Promise.all([
      call("share_diagnostics_cmd", {
        sessionId: session.value?.sessionId || null,
      }),
      loadIdentityInfo(),
    ]);
    if (consumeResult(result, "读取诊断失败", { ignoreEnded: true })) {
      diagnostics.value = result;
      navigateTo("diagnostics");
    }
  } catch (e) {
    consumeResult({ ok: false, error: e?.message || String(e) }, "读取诊断失败");
  } finally {
    busy.value = "";
  }
}

// 手机投屏会话摘要（设备中心·手机卡片）：本机投屏中的手机可被控制端远程操作
const mirrorSession = ref(null);
let mirrorSessionTimer = 0;

async function loadMirrorSession() {
  // 失败保留上一态（避免状态黄绿闪跳）；仅成功时更新。
  // 多会话(2026-12-21): 后端返回快照数组(最新在前), 卡片取最新一条
  try {
    const result = await call("phone_mirror_session_cmd", {}, 4000);
    const list = Array.isArray(result) ? result : result ? [result] : [];
    mirrorSession.value = list[0] || null;
  } catch (_) { /* 保留上次结果 */ }
}

async function loadIdentityInfo() {
  const generation = ++identityGeneration;
  try {
    const [identityResult, trustedResult] = await Promise.allSettled([
      call("share_identity_status_cmd"),
      call("share_trusted_devices_cmd", { includeRevoked: false }),
    ]);
    if (generation !== identityGeneration) return;
    const identity = identityResult.status === "fulfilled" ? identityResult.value : null;
    const trusted = trustedResult.status === "fulfilled" ? trustedResult.value : null;
    if (identity?.ok && identity.identity) {
      identityInfo.value = {
        ...identityInfo.value,
        ...identity.identity,
        code: "",
        error: "",
      };
    } else {
      identityInfo.value = {
        ...identityInfo.value,
        available: false,
        code: identity?.code || "identity-unavailable",
        error: identity?.error || (
          identityResult.status === "rejected"
            ? identityResult.reason?.message || String(identityResult.reason)
            : "无法读取设备身份"
        ),
      };
      trustedDevices.value = [];
    }
    if (trusted?.ok && Array.isArray(trusted.devices)) {
      trustedDevices.value = trusted.devices;
      identityInfo.value.trustedDevices = Number(
        trusted.activeCount ?? trusted.devices.length,
      );
      identityInfo.value.trustStoreAvailable = true;
    } else {
      trustedDevices.value = [];
      identityInfo.value.trustedDevices = 0;
      identityInfo.value.trustStoreAvailable = false;
      identityInfo.value.error = trusted?.error || (
        trustedResult.status === "rejected"
          ? trustedResult.reason?.message || String(trustedResult.reason)
          : "无法读取可信设备"
      );
    }
    if (!identityInfo.value.available) {
      trustedDevices.value = [];
      identityInfo.value.trustedDevices = 0;
      identityInfo.value.trustStoreAvailable = false;
    }
  } catch (e) {
    if (generation !== identityGeneration) return;
    identityInfo.value = {
      ...identityInfo.value,
      available: false,
      code: "identity-unavailable",
      error: e?.message || String(e),
    };
    trustedDevices.value = [];
    identityInfo.value.trustedDevices = 0;
  }
}

async function revokeTrustedDevice(device) {
  if (!device?.deviceId || busy.value) return;
  const confirmed = await confirmAction(
    `撤销「${device.name}」的可信权限？`,
    "移除可信设备",
  );
  if (!confirmed) return;
  busy.value = `revoke:${device.deviceId}`;
  try {
    const result = await call("share_trusted_device_revoke_cmd", {
      deviceId: device.deviceId,
    });
    if (!result?.ok) {
      toast(result?.error || "撤销可信设备失败", "error", 4200);
      return;
    }
    trustedDevices.value = Array.isArray(result.devices) ? result.devices : [];
    identityInfo.value.trustedDevices = Number(
      result.activeCount ?? trustedDevices.value.length,
    );
    toast("已撤销设备可信权限");
  } catch (e) {
    toast(e?.message || String(e), "error", 4200);
  } finally {
    busy.value = "";
  }
}

const controllerWindowPending = "控制窗口仍在打开，可能稍后出现，请等待当前操作完成";

async function openControllerWindow(url, deviceName) {
  if (previewMode) return { ok: true };
  if (controllerWindowOpening) return { ok: false, error: controllerWindowPending };
  controllerWindowOpening = true;
  const request = invoke("share_open_controller_cmd", { url, deviceName }).finally(() => {
    controllerWindowOpening = false;
  });
  let timer;
  try {
    // Bound feedback only: timing out neither cancels IPC nor permits a retry.
    return await Promise.race([
      request,
      new Promise(resolve => {
        timer = setTimeout(() => resolve({ ok: false, error: controllerWindowPending }), 6000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

function shortDeviceId(value) {
  const text = String(value || "");
  return text.length > 24 ? `${text.slice(0, 16)}…${text.slice(-6)}` : text || "尚未生成";
}

// 可停止等待配对结果，但提交原生窗口命令后不可撤回。
const connectStage = ref("");
const canCancelConnect = ref(false);
let connectStageTimer = 0;
let connectGeneration = 0;

// 画质偏好: 五档照设计稿规格, 持久化本地; 连接会话的生效链路在协议 capability 批次接入
const QUALITY_STORAGE_KEY = "wft-share-quality";
const QUALITY_OPTIONS = [
  { value: "fluid", label: "流畅", desc: "1080p · 60fps · 8 Mbps，滚动与动画更顺滑 · 优先使用 H.265 / HEVC" },
  { value: "hd", label: "高清", desc: "1440p · 60fps · 16 Mbps，设计/看图 · 优先使用 H.265 / HEVC" },
  { value: "original", label: "原画", desc: "原始分辨率 · 60fps · 30 Mbps，局域网 · 优先使用 H.265 / HEVC" },
];
const shareQuality = ref((() => {
  try {
    const saved = localStorage.getItem(QUALITY_STORAGE_KEY);
    if (saved && QUALITY_OPTIONS.some((opt) => opt.value === saved)) return saved;
  } catch (e) { diagTick("app:catch", e); }
  return "fluid";
})());
const qualityDesc = computed(() =>
  QUALITY_OPTIONS.find((opt) => opt.value === shareQuality.value)?.desc || "");
function setShareQuality(value) {
  shareQuality.value = value;
  try { localStorage.setItem(QUALITY_STORAGE_KEY, value); } catch (e) { diagTick("app:catch", e); }
}

function stopConnectStageTimer() {
  clearInterval(connectStageTimer);
  connectStageTimer = 0;
}

function cancelConnect() {
  if (!canCancelConnect.value) return;
  connectGeneration += 1;
  stopConnectStageTimer();
  canCancelConnect.value = false;
  connectStage.value = "已停止等待，不会打开控制窗口。设备可能仍会保存到列表中。";
  busy.value = "";
}

async function connectByCode() {
  const controlCode = pairingCodeInput.value.replace(/\D/g, "").slice(0, 6);
  pairingCodeInput.value = controlCode;
  if (controlCode.length !== 6 || busy.value) return;
  if (controllerWindowOpening) { toast(controllerWindowPending, "error", 4200); return; }
  const generation = ++connectGeneration;
  busy.value = "code-connect";
  canCancelConnect.value = true;
  const startedAt = Date.now();
  connectStage.value = "正在寻找设备…";
  connectStageTimer = window.setInterval(() => {
    if (generation !== connectGeneration) return;
    const elapsed = Math.floor((Date.now() - startedAt) / 1000);
    connectStage.value =
      elapsed < 3 ? "正在寻找设备…"
      : elapsed < 10 ? "正在校验设备身份…"
      : `网络较慢，仍在尝试…（已等待 ${elapsed} 秒）`;
  }, 400);
  try {
    const result = await call(
      "share_connect_code_cmd",
      // quality: 连接会话生效链路待协议 capability 批次(老版本 deny_unknown_fields 兼容门禁), 先随请求携带
      { controlCode, quality: shareQuality.value },
      50000,
    );
    if (generation !== connectGeneration) return;
    if (!result?.ok) {
      toast(result?.error || "连接码控制失败", "error", 4200);
      return;
    }
    if (!result.shareUrl) {
      toast("目标设备未返回远程控制地址", "error", 4200);
      return;
    }
    canCancelConnect.value = false;
    stopConnectStageTimer();
    connectStage.value = "正在打开控制窗口…";
    const opened = await openControllerWindow(
      result.shareUrl,
      result.device?.name || "远程设备",
    );
    if (generation !== connectGeneration) return;
    if (opened?.ok) {
      pairingCodeInput.value = "";
      toast(`已连接「${result.device?.name || "远程设备"}」`);
      await loadIdentityInfo();
    } else {
      toast(opened?.error || "无法打开远程控制窗口", "error", 4200);
    }
  } catch (e) {
    if (generation !== connectGeneration) return;
    toast(e?.message || String(e), "error", 4200);
  } finally {
    if (generation === connectGeneration) {
      stopConnectStageTimer();
      canCancelConnect.value = false;
      connectStage.value = "";
      busy.value = "";
    }
  }
}

function openSessionHome() {
  resetNavigation("home");
}

// 复制反馈: 对勾 + 已复制(2s 自动回落)
const codeCopied = ref(false);
let codeCopiedTimer = 0;

async function copyOwnControlCode() {
  if (!identityInfo.value.controlCode) {
    toast("连接码尚未生成", "error", 4200);
    return;
  }
  try {
    const copied = await writeClipboard(identityInfo.value.controlCode);
    if (copied) {
      codeCopied.value = true;
      if (codeCopiedTimer) clearTimeout(codeCopiedTimer);
      codeCopiedTimer = window.setTimeout(() => {
        codeCopied.value = false;
        codeCopiedTimer = 0;
      }, 2000);
    } else {
      toast("复制失败，请手动选择连接码", "error", 4200);
    }
  } catch (e) {
    toast(e?.message || "复制失败，请手动选择连接码", "error", 4200);
  }
}

// 可信设备连接的取消(2026-12-25 深检 P3-6): 代际 +1 使迟到结果不落地;
// 后端侧待批准请求按自身 TTL 过期, 无需也无法撤销。
function cancelTrustedConnect() {
  if (busy.value !== "trusted-connect") return;
  connectGeneration += 1;
  busy.value = "";
  toast("已停止等待；设备批准后可从列表再次连接", 4200);
}

async function handleDeviceConnect(device) {
  if (!device?.deviceId || busy.value) return;
  await ensureEnginePack(() => doHandleDeviceConnect(device));
}

async function doHandleDeviceConnect(device) {
  if (!device?.deviceId || busy.value) return;
  if (controllerWindowOpening) { toast(controllerWindowPending, "error", 4200); return; }
  if (!device.controlTrusted) {
    toast("此设备需要重新授权，请输入对方当前显示的连接码", "error", 4200);
    return;
  }
  const generation = ++connectGeneration;
  busy.value = "trusted-connect";
  try {
    const started = await call("share_trusted_device_connect_cmd", { deviceId: device.deviceId, level: "control" }, 30000);
    if (generation !== connectGeneration) return;
    if (!started?.ok || !started.requestId) {
      toast(started?.error || "连接设备失败", "error", 4200);
      return;
    }
    for (let attempt = 0; attempt < 6; attempt += 1) {
      const status = await call("share_connect_status_cmd", { requestId: started.requestId }, 10000);
      if (generation !== connectGeneration) return;
      if (!status?.ok) {
        toast(status?.error || "读取连接状态失败", "error", 4200);
        return;
      }
      if (status.state === "approved" && status.shareUrl) {
        const opened = await openControllerWindow(status.shareUrl, device.name || "远程设备");
        if (generation !== connectGeneration) return;
        if (opened?.ok) {
          toast(`已连接「${device.name || "远程设备"}」`);
        } else {
          toast(opened?.error || "无法打开远程控制窗口", "error", 4200);
        }
        return;
      }
      if (status.state !== "pending") break;
      await new Promise((resolve) => window.setTimeout(resolve, 350));
      if (generation !== connectGeneration) return;
    }
    toast("目标设备尚未批准连接，请稍后重试", "error", 4200);
  } catch (error) {
    if (generation === connectGeneration) toast(error?.message || String(error), "error", 4200);
  } finally {
    if (generation === connectGeneration) busy.value = "";
  }
}

function fmtSize(bytes) {
  const mb = bytes / (1024 * 1024);
  return mb >= 1 ? `${mb.toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

function formatTime(ms) {
  // 审计条目会跨天: 只显示时分无法区分日期, 按规范补全月日时分
  try {
    const d = new Date(ms);
    const p = (n) => String(n).padStart(2, "0");
    if (Number.isNaN(d.getTime())) return "--";
    return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
  } catch (_) {
    return "--";
  }
}

onMounted(() => {
  refreshStatus();
  loadIdentityInfo();
  loadMirrorSession();
  pollTimer = setInterval(() => refreshStatus(true), 1200);
  mirrorSessionTimer = setInterval(loadMirrorSession, 5000);
});

onUnmounted(() => {
  connectGeneration += 1;
  stopConnectStageTimer();
  clearInterval(pollTimer);
  clearInterval(mirrorSessionTimer);
  if (codeCopiedTimer) { clearTimeout(codeCopiedTimer); codeCopiedTimer = 0; }
  pollGeneration++;
  identityGeneration++;
});
</script>

<template>
  <section ref="workspaceRoot" class="remote-workspace" :class="{ 'remote-preview': previewMode }">
    <svg class="remote-sprite" aria-hidden="true">
      <symbol id="ri-back" viewBox="0 0 24 24"><path d="M19 12H5M11 6l-6 6 6 6"/></symbol>
      <symbol id="ri-shield" viewBox="0 0 24 24"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/><path d="M9 12l2 2 4-4"/></symbol>
      <symbol id="ri-copy" viewBox="0 0 24 24"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 012-2h10"/></symbol>
      <symbol id="ri-wifi" viewBox="0 0 24 24"><path d="M2 8.5a15 15 0 0120 0M5 12a10 10 0 0114 0M8.5 15.5a5 5 0 017 0M12 19h.01"/></symbol>
      <symbol id="ri-macbook" viewBox="0 0 24 24"><rect x="3" y="5" width="18" height="11" rx="2"/><path d="M2 19h20"/></symbol>
      <symbol id="ri-check" viewBox="0 0 24 24"><polyline points="20 6 9 17 4 12"/></symbol>
      <symbol id="ri-pc" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="12.5" rx="2"/><path d="M12 16.5v2.5"/><path d="M8.5 21h7"/></symbol>
      <symbol id="ri-phone" viewBox="0 0 24 24"><rect x="7" y="2.5" width="10" height="19" rx="2.4"/><path d="M10.5 5h3"/><circle cx="12" cy="18.2" r=".9"/></symbol>
    </svg>

    <header class="app-top">
      <div class="app-top-copy">
        <div class="app-top-title">
          <button v-if="screen !== 'home'" class="ap-back" type="button" aria-label="返回上一页" @click="goBack">
            <svg class="icon"><use href="#ri-back"/></svg>
          </button>
          <h1>{{ topTitle }}</h1>
          <span v-if="previewMode" class="ap-pill amber">预览数据</span>
        </div>
        <p v-if="topSubtitle">{{ topSubtitle }}</p>
      </div>
      <div class="app-top-actions">
        <span class="ap-secure" title="连接安全：连接码直达，画面与输入走本地加密通道">
          <svg class="icon"><use href="#ri-shield"/></svg>连接码直达
        </span>
        <span v-if="topPillText" class="ap-pill" :class="topPillTone">
          <span class="ap-dot" :class="topPillTone"></span>{{ topPillText }}
        </span>
      </div>
    </header>

        <!-- 共享引擎能力包缺失确认框: 只列该功能缺的组件, 下载后自动续连 -->
    <div v-if="engineGate" class="ap-overlay" role="dialog" aria-modal="true" aria-labelledby="ap-gate-title" @click.self="engineGateBusy ? null : (engineGate = null)">
      <section class="ap-gate-card">
        <header class="ap-gate-head">
          <h2 id="ap-gate-title">需要下载组件</h2>
          <p>依赖组件未下载的功能不可用；下载一次，之后离线可用。共享桌面需要以下组件。</p>
          <button class="ap-gate-close" type="button" aria-label="关闭" :disabled="engineGateBusy" @click="engineGate = null">×</button>
        </header>
        <div class="ap-gate-body">
          <label v-for="group in engineGate.missing" :key="group.id" class="ap-gate-row" :class="{ unsupported: group.supported === false }">
            <input v-if="engineGate.missing.length > 1 && group.supported !== false" type="checkbox" v-model="engineGate.checked[group.id]" />
            <span class="ap-gate-name">{{ group.label }}<span v-if="group.supported === false" class="ap-gate-tag">当前平台不可用</span></span>
            <span class="ap-gate-size">{{ group.supported === false ? "—" : formatBytes(group.totalBytes) }}</span>
          </label>
          <p class="ap-gate-hint">只下载勾选项；完成后自动继续刚才的操作。</p>
        </div>
        <footer class="ap-gate-foot">
          <span v-if="engineGate.missing.length > 1" class="ap-gate-sum">已选 {{ engineGate.missing.filter(group => engineGate.checked[group.id]).length }}/{{ engineGate.missing.length }} 项</span>
          <button class="ap-btn" type="button" :disabled="engineGateBusy" @click="engineGate = null">取消</button>
          <button class="ap-btn small primary" type="button" :disabled="engineGateBusy || !engineGate.missing.some(group => group.supported !== false && (engineGate.missing.length === 1 || engineGate.checked[group.id]))" @click="confirmEngineGate">
            {{ engineGateBusy ? "下载中…" : "下载并继续" }}
          </button>
        </footer>
      </section>
    </div>

<div class="app-content" :class="{ 'ap-home-content': screen === 'home' }">
      <div v-if="loading" class="rw-state">
        <span class="rw-spinner" aria-hidden="true"></span>
        <h2>正在读取共享状态</h2>
        <p>会话只保存在主进程内存中，不上传云端。</p>
      </div>

      <div v-else-if="!available" class="rw-state">
        <span class="rw-state-icon">!</span>
        <h2>当前构建未启用共享桌面</h2>
        <p>使用 share-desktop feature 重新构建后即可使用会话控制面。</p>
      </div>

      <template v-else>
        <div v-if="error" class="rw-error" role="alert">{{ error }}</div>

        <div v-if="screen === 'home'" class="rw-page ap-home-page">
          <div class="ap-home-surface">
            <section class="ap-host-section" aria-label="这台电脑">
              <div class="ap-section-head">
                <div class="ap-section-title">
                  <span class="ap-kicker">本机</span>
                  <h2>{{ identityInfo.deviceName || props.deviceName || "本机设备" }}</h2>
                  <span>{{ sourceTitle }} · 连接码长期有效</span>
                </div>
              </div>

              <div class="ap-host-main">
                <div class="ap-device-glyph" aria-hidden="true">
                  <svg class="icon"><use href="#ri-pc"/></svg>
                </div>

                <div class="ap-host-copy">
                  <div class="ap-status-row">
                    <span class="ap-dot" :class="hasActiveSession ? topPillTone : 'mint'"></span>
                    {{ hasActiveSession ? `${currentViewer?.name || "远程设备"} 正在控制本机` : "等待其他设备通过连接码控制" }}
                  </div>
                  <div class="ap-code-caption">
                    <span>本机连接码</span>
                    <small>点击即可复制，只告诉信任的人</small>
                  </div>
                  <button class="ap-own-code" :class="{ copied: codeCopied }" type="button" :aria-label="`复制本机连接码 ${identityInfo.controlCode || ''}`" @click="identityInfo.controlCode ? copyOwnControlCode() : loadIdentityInfo()">
                    <b>{{ identityInfo.controlCode || (identityInfo.code ? "不可用" : "读取中") }}</b>
                    <span v-if="codeCopied" class="ap-copied">已复制</span>
                    <svg class="icon"><use :href="codeCopied ? '#ri-check' : '#ri-copy'"/></svg>
                  </button>
                  <p v-if="!identityInfo.available && identityInfo.error" class="ap-inline-note">
                    {{ identityInfo.error }} · 点击本机连接码重试
                  </p>
                  <div v-if="hasActiveSession" class="ap-actions">
                    <button class="ap-btn primary danger" type="button" :disabled="!!busy" @click="control('end')">
                      断开当前控制
                    </button>
                  </div>
                </div>
              </div>
            </section>

            <aside class="ap-connect-section" aria-label="远程控制">
              <div class="ap-section-head">
                <div class="ap-section-title">
                  <span class="ap-kicker">远程控制</span>
                  <h2>连接到另一台设备</h2>
                </div>
              </div>

              <div class="ap-quick-connect">
                <div class="ap-code-row-head">
                  <span class="ap-code-label">对方的控制码</span>
                  <button class="ap-code-clear" type="button" aria-label="清空连接码" @click="pairingCodeInput = ''; codeInputEl?.focus()">清空</button>
                </div>
                <div
                  class="ap-code-boxes"
                  role="group"
                  aria-label="输入对方 6 位连接码"
                  @click="codeInputEl?.focus()"
                >
                  <span
                    v-for="(_, i) in 6"
                    :key="i"
                    class="ap-code-box"
                    :class="{ filled: i < pairingCodeInput.length, focus: codeFocused && i === pairingCodeInput.length }"
                    aria-hidden="true"
                  >{{ pairingCodeInput[i] || "" }}</span>
                  <input
                    ref="codeInputEl"
                    v-model="pairingCodeInput"
                    class="ap-code-input"
                    @input="pairingCodeInput = pairingCodeInput.replace(/\D/g, '').slice(0, 6)"
                    inputmode="numeric"
                    autocomplete="one-time-code"
                    maxlength="6"
                    aria-label="输入对方 6 位连接码"
                    @focus="codeFocused = true"
                    @blur="codeFocused = false"
                    @keydown.enter.prevent="connectByCode"
                  >
                </div>
                <p class="ap-code-hint">输入对方设备主页上的 6 位连接码</p>
              </div>

              <div class="ap-quality">
                <span class="ap-quality-title">画质</span>
                <div class="ap-quality-seg" role="radiogroup" aria-label="画质">
                  <button
                    v-for="opt in QUALITY_OPTIONS"
                    :key="opt.value"
                    type="button"
                    role="radio"
                    :aria-checked="shareQuality === opt.value"
                    :class="{ active: shareQuality === opt.value }"
                    @click="setShareQuality(opt.value)"
                  >{{ opt.label }}</button>
                </div>
                <p class="ap-quality-desc" aria-live="polite">{{ qualityDesc }}</p>
              </div>
              <div class="ap-code-actions">
                <button class="ap-btn primary ap-code-connect" type="button" :disabled="!!busy || !/^\d{6}$/.test(pairingCodeInput)" @click="connectByCode">
                  {{ busy === "code-connect" ? "连接中…" : "连接" }}
                </button>
                <button v-if="canCancelConnect" class="ap-btn ap-code-cancel" type="button" @click="cancelConnect">停止等待</button>
              </div>
              <p class="ap-code-hint" role="status" aria-atomic="true">{{ connectStage }}</p>
            </aside>

            <section class="ap-devices-card" aria-label="我连过的设备">
              <div class="ap-connect-list-head">
                <b>我连过的设备</b>
                <span>{{ deviceRows.length }} 台</span>
              </div>

              <div v-if="deviceRows.length" class="ap-device-list ap-connect-list">
                <div v-for="device in deviceRows" :key="device.device.deviceId" class="ap-device-row">
                  <span class="ap-avatar">{{ device.initials }}</span>
                  <div class="ap-device-copy">
                    <b>{{ device.name }}</b>
                    <small>{{ device.detail }}</small>
                  </div>
                  <button class="ap-btn small primary" type="button" :disabled="!!busy" :aria-label="`连接 ${device.name}`" @click="handleDeviceConnect(device.device)">
                    {{ busy === "code-connect" ? "连接中…" : "连接" }}
                  </button>
                  <button class="ap-btn small" type="button" :disabled="!!busy" :aria-label="`移除 ${device.name}`" @click="revokeTrustedDevice(device.device)">{{ busy === `revoke:${device.device.deviceId}` ? "移除中…" : "移除" }}</button>
                </div>
              </div>
              <div v-else class="ap-connect-empty">
                <span class="ap-empty-icon" aria-hidden="true">
                  <svg class="icon"><use href="#ri-macbook"/></svg>
                </span>
                <div>
                  <b>还没有连接过的设备</b>
                  <span>连接成功后会自动保存在这里，下次一键控制。</span>
                </div>
              </div>
            </section>

            <section class="ap-host-section ap-phone-section" aria-label="手机">
              <div class="ap-section-head">
                <div class="ap-section-title">
                  <h2>手机</h2>
                  <span>手机投屏 · 远程操作已连接的手机</span>
                </div>
              </div>

              <div class="ap-phone-row">
                <div class="ap-device-glyph" aria-hidden="true">
                  <svg class="icon"><use href="#ri-phone"/></svg>
                </div>

                <div class="ap-host-copy">
                  <div class="ap-status-row">
                    <span class="ap-dot" :class="mirrorSession ? 'mint' : 'muted'"></span>
                    {{ mirrorSession
                      ? `${mirrorSession.deviceName || "手机"} 正在投屏 · 控制端可远程操作`
                      : "连接手机并开始投屏后，可在另一台电脑上远程操作此手机" }}
                  </div>
                  <div class="ap-actions">
                    <button v-if="!mirrorSession" class="ap-btn" type="button" @click="emit('go-mirror')">去开启投屏</button>
                  </div>
                  <p class="ap-muted-note">
                    控制端连接本机后即可远程操作手机。
                  </p>
                </div>
              </div>
            </section>
          </div>
        </div>

        <div v-else-if="screen === 'devices'" class="rw-page">
          <div class="ap-devices-grid">
            <section class="ap-list-panel" aria-label="我的设备">
              <div class="ap-section-head"><h2>我的设备</h2><span>{{ deviceRows.length }} 台设备</span></div>
              <template v-if="deviceRows.length">
                <div v-for="device in deviceRows" :key="device.device.deviceId" class="ap-trust-row">
                  <span class="ap-avatar">{{ device.initials }}</span>
                  <div class="ap-trust-copy">
                    <b>{{ device.name }} <span class="badge">{{ device.badge }}</span></b>
                    <small>{{ device.detail }}</small>
                  </div>
                  <div class="ap-trust-actions">
                    <button class="ap-btn small primary" type="button" :disabled="!!busy" :aria-label="`连接 ${device.name}`" @click="handleDeviceConnect(device.device)">
                      {{ busy === "trusted-connect" ? "连接中…" : "连接" }}
                    </button>
                    <button v-if="busy === 'trusted-connect'" class="ap-btn small" type="button" @click="cancelTrustedConnect">停止等待</button>
                    <button class="ap-btn small danger" type="button" :disabled="!!busy" :aria-label="`移除 ${device.name}`" @click="revokeTrustedDevice(device.device)">{{ busy === `revoke:${device.device.deviceId}` ? "移除中…" : "移除" }}</button>
                  </div>
                </div>
              </template>
              <div v-else class="ap-empty-copy">
                <b>还没有连接过的设备</b>
                <span>输入对方电脑显示的本机连接码，连接成功后自动保存。</span>
              </div>
              <div class="ap-quick-connect">
                <div class="ap-code-row-head">
                  <span class="ap-code-label">对方的控制码</span>
                  <button class="ap-code-clear" type="button" aria-label="清空连接码" @click="pairingCodeInput = ''; codeInputEl?.focus()">清空</button>
                </div>
                <div
                  class="ap-code-boxes"
                  role="group"
                  aria-label="输入对方 6 位连接码"
                  @click="codeInputEl?.focus()"
                >
                  <span
                    v-for="(_, i) in 6"
                    :key="i"
                    class="ap-code-box"
                    :class="{ filled: i < pairingCodeInput.length, focus: codeFocused && i === pairingCodeInput.length }"
                    aria-hidden="true"
                  >{{ pairingCodeInput[i] || "" }}</span>
                  <input
                    ref="codeInputEl"
                    v-model="pairingCodeInput"
                    class="ap-code-input"
                    @input="pairingCodeInput = pairingCodeInput.replace(/\D/g, '').slice(0, 6)"
                    inputmode="numeric"
                    autocomplete="one-time-code"
                    maxlength="6"
                    aria-label="输入对方 6 位连接码"
                    @focus="codeFocused = true"
                    @blur="codeFocused = false"
                    @keydown.enter.prevent="connectByCode"
                  >
                </div>
                <p class="ap-code-hint">输入对方设备主页上的 6 位连接码</p>
              </div>
              <div class="ap-code-actions">
                <button class="ap-btn primary ap-code-connect" type="button" :disabled="!!busy || !/^\d{6}$/.test(pairingCodeInput)" @click="connectByCode">
                  {{ busy === "code-connect" ? "连接中…" : "连接" }}
                </button>
                <button v-if="canCancelConnect" class="ap-btn ap-code-cancel" type="button" @click="cancelConnect">停止等待</button>
              </div>
              <p class="ap-code-hint" role="status" aria-atomic="true">{{ connectStage }}</p>
              <div class="ap-network-note">连接码控制会校验设备签名并自动接通；连接成功后设备保存在列表中，之后一键控制。</div>
            </section>

            <aside class="ap-network-panel" aria-label="网络与私网">
              <div class="ap-section-head"><h2>网络</h2><button class="ap-link" type="button" :disabled="!!busy" aria-label="查看网络诊断详情" @click="loadDiagnostics">诊断</button></div>
              <div class="ap-network-row">
                <span class="ap-ico"><svg class="icon"><use href="#ri-wifi"/></svg></span>
                <div><b>局域网直连</b><small>同一局域网 · 连接码直达</small></div>
                <span class="ap-pill" :class="serviceOnline ? 'mint' : 'amber'">{{ serviceOnline ? "已连接" : "未启动" }}</span>
              </div>
              <button class="ap-btn small full" type="button" @click="networkBoundaryOpen = !networkBoundaryOpen">
                {{ networkBoundaryOpen ? "收起网络边界" : "查看网络边界" }}
              </button>
              <div v-if="networkBoundaryOpen" class="ap-network-note">
                连接码仅在局域网内定位设备；画面与输入通过本地 WebRTC 通道传输。
              </div>
              <details class="ap-details">
                <summary>查看路径详情</summary>
                <p>两台设备需处于同一局域网，并开启 CC Flash 局域网服务。</p>
              </details>
            </aside>
          </div>
        </div>

        <div v-else-if="screen === 'diagnostics'" class="rw-page">
          <div class="ap-diag-grid">
            <section class="ap-diag-panel" aria-label="连接诊断">
              <div class="ap-section-head"><h2>连接诊断</h2><span>{{ diagnostics ? "刚刚更新" : "尚未读取" }}</span></div>
              <div class="ap-diag-card" :class="session ? 'mint' : 'amber'">
                <h3><span class="ap-dot" :class="session ? 'mint' : 'amber'"></span>{{ session ? stateText : "当前没有共享会话" }}</h3>
                <p>{{ session ? sessionStateView.detail : "共享控制面可用，当前没有进行中的会话。" }}</p>
                <div class="ap-diag-stats">
                  <span>局域网直连</span><span>延迟 {{ rttText }}</span><span>{{ mediaPolicyText }}</span>
                </div>
              </div>
              <div class="ap-diag-card" :class="identityHealthy ? 'mint' : 'amber'">
                <h3><span class="ap-dot" :class="identityHealthy ? 'mint' : 'amber'"></span>设备身份</h3>
                <p>{{ identityInfo.available ? identityStateText : (identityInfo.error || "当前构建未启用系统安全存储身份") }}</p>
                <div class="ap-diag-stats">
                  <span class="ap-identity-id">{{ identityInfo.deviceId }}</span>
                  <span>控制码 {{ identityInfo.controlCode || "未生成" }}</span>
                  <span>{{ trustedDeviceCount }} 台已连接设备</span>
                </div>
                <p v-if="identityInfo.available" class="ap-muted-note">私钥保存在系统安全存储。</p>
              </div>
              <div v-if="['suspended', 'reconnecting'].includes(session?.state)" class="ap-diag-card amber">
                <h3><span class="ap-dot amber"></span>{{ connectionSummary }}</h3>
                <p>输入已经释放。连接恢复后会按已保存设备身份和当前会话策略重建。</p>
                <div class="ap-diag-actions">
                  <button class="ap-btn primary small" type="button" @click="openSessionHome">查看会话</button>
                  <button class="ap-btn small" type="button" @click="loadDiagnostics">重新诊断</button>
                </div>
              </div>
              <details class="ap-details">
                <summary>诊断详情</summary>
                <p>构建 {{ diagnostics?.build || "share-desktop/lan-v6" }}；共享协议 v{{ diagnostics?.protocolVersion || 5 }}；媒体服务 {{ diagnostics?.mediaWorker?.connected ? "已连接" : "未连接" }}。诊断不包含画面、按键或剪贴板内容。</p>
                <div class="ap-diagnostic-metrics">
                  <div><span>首帧</span><b>{{ firstFrameText }}</b></div>
                  <div><span>目标帧率</span><b>{{ fpsText }}</b></div>
                  <div><span>延迟</span><b>{{ rttText }}</b></div>
                  <div><span>码率</span><b>{{ bitrateText }}</b></div>
                </div>
              </details>
              <details v-if="diagnostics?.audit?.length" class="ap-details">
                <summary>脱敏审计 · {{ diagnostics.audit.length }} 条</summary>
                <div class="ap-audit-list">
                  <div v-for="item in diagnostics.audit" :key="item.atMs + item.action">
                    <time>{{ formatTime(item.atMs) }}</time><b>{{ item.action }}</b><span>{{ item.detail }}</span><em :class="item.outcome">{{ item.outcome }}</em>
                  </div>
                </div>
              </details>
            </section>

            <aside class="ap-settings-panel" aria-label="隐私与权限设置">
              <div class="ap-section-head"><h2>隐私与权限</h2><button class="ap-link" type="button" @click="emit('go-service')">系统设置</button></div>
              <div class="ap-setting-row">
                <div class="ap-setting-copy"><b>锁屏自动暂停</b><small>锁屏、休眠和切换用户时立即停止采集并释放输入。</small></div>
                <span class="ap-pill mint">固定启用</span>
              </div>
              <button class="ap-btn small full" type="button" @click="emit('go-service')">打开系统权限设置</button>
            </aside>
          </div>
        </div>
      </template>
    </div>
  </section>
</template>

<style scoped>
/* 共享引擎能力包确认框(2026-12-25): 与手机投屏组件确认框同构, 复用 ap 视觉变量 */
.ap-overlay {
  position: fixed; inset: 0; z-index: 60;
  display: flex; align-items: center; justify-content: center;
  background: color-mix(in srgb, var(--text) 55%, transparent); backdrop-filter: blur(2px);
}
.ap-gate-card {
  width: min(408px, calc(100vw - 32px)); max-height: calc(100vh - 48px);
  overflow: auto; border-radius: 16px; border: 1px solid var(--rw-line);
  background: var(--card); box-shadow: 0 18px 48px color-mix(in srgb, var(--text) 35%, transparent);
  animation: rw-in .18s ease;
}
.ap-gate-head { position: relative; padding: 18px 44px 10px 20px; }
.ap-gate-head h2 { margin: 0; color: var(--rw-text); font-size: 16.5px; font-weight: 650; letter-spacing: -.3px; }
.ap-gate-head p { margin: 6px 0 0; color: var(--rw-text2); font-size: 12px; line-height: 1.65; }
.ap-gate-close {
  position: absolute; top: 12px; right: 10px; border: 0; background: transparent;
  color: var(--rw-text2); font-size: 16px; cursor: pointer; padding: 4px 8px; border-radius: 8px;
}
.ap-gate-close:hover:not(:disabled) { color: var(--rw-text); background: var(--card-hover); }
.ap-gate-body { display: grid; gap: 0; padding: 4px 20px 0; }
.ap-gate-row {
  display: flex; align-items: center; gap: 10px; padding: 12px 2px;
  border-bottom: .75px solid var(--rw-line); cursor: pointer;
}
.ap-gate-row:last-of-type { border-bottom: 0; }
.ap-gate-row input[type="checkbox"] { width: 16px; height: 16px; flex: 0 0 auto; margin: 0; accent-color: var(--accent); cursor: pointer; }
.ap-gate-row.unsupported { opacity: .6; }
.ap-gate-name { flex: 1 1 auto; min-width: 0; color: var(--rw-text); font-size: 13.5px; font-weight: 600; line-height: 1.45; }
.ap-gate-tag {
  display: inline-block; margin-left: 6px; padding: 1px 7px; border-radius: 999px;
  background: var(--card-hover); color: var(--rw-text2); font-size: 11px; font-weight: 550; vertical-align: 1px;
}
.ap-gate-size { flex: 0 0 auto; color: var(--rw-text2); font-size: 12.5px; font-variant-numeric: tabular-nums; }
.ap-gate-hint { margin: 10px 0 0; color: var(--rw-text2); font-size: 11.5px; line-height: 1.6; }
.ap-gate-foot { display: flex; align-items: center; justify-content: flex-end; gap: 10px; padding: 14px 20px 18px; }
.ap-gate-sum { margin-right: auto; color: var(--rw-text2); font-size: 12px; font-variant-numeric: tabular-nums; }
.remote-workspace {
  --rw-bg: var(--bg);
  --rw-bg-2: var(--bg2);
  --rw-panel: var(--panel);
  --rw-text: var(--text);
  --rw-muted: var(--text2);
  --rw-faint: var(--text3);
  --rw-line: var(--card-border);
  --rw-line-strong: color-mix(in srgb, var(--card-border) 72%, var(--text3));
  --rw-mint: var(--success);
  --rw-mint-bg: var(--success-bg);
  --rw-amber: var(--warning);
  --rw-amber-bg: var(--warning-bg);
  --rw-coral: var(--danger);
  --rw-coral-bg: var(--danger-bg);
  --rw-blue: var(--accent);
  --rw-blue-bg: var(--accent-bg);
  --rw-mono: "SFMono-Regular", "SF Mono", Menlo, Consolas, monospace;
  /* 皮肤 token 别名由 phone-mirror-theme.test.js 门禁锁定, 勿删 */
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  color: var(--rw-text);
  background: var(--rw-bg);
  color-scheme: dark;
  overflow-y: auto;
}
[data-mode="light"] .remote-workspace { color-scheme: light; }
.remote-workspace * { box-sizing: border-box; }
.remote-workspace button, .remote-workspace input, .remote-workspace select { font: inherit; }
.remote-workspace button { cursor: pointer; }
.remote-workspace button:disabled { cursor: not-allowed; opacity: .58; }
.remote-sprite { position: absolute; width: 0; height: 0; overflow: hidden; }
.icon { width: 18px; height: 18px; flex: 0 0 auto; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; }
.app-top {
  position: sticky; top: 0; z-index: 20;
  min-height: 64px; display: flex; align-items: center; justify-content: space-between; gap: 18px;
  padding: 10px clamp(14px, 2vw, 24px); border-bottom: 1px solid var(--rw-line); background: color-mix(in srgb, var(--bg) 92%, transparent);
  backdrop-filter: blur(14px);
}
.app-top-copy { min-width: 0; }
.app-top-title { display: flex; align-items: center; gap: 8px; min-width: 0; }
.ap-back {
  width: 34px; height: 34px; flex: 0 0 auto; display: grid; place-items: center;
  border: 1px solid var(--rw-line); border-radius: 9px; background: var(--card); color: var(--rw-muted);
}
.ap-back:hover { border-color: color-mix(in srgb, var(--accent) 42%, var(--rw-line)); background: var(--rw-blue-bg); color: var(--accent-text); }
.ap-back .icon { width: 16px; height: 16px; }
.app-top h1 { margin: 0; font-size: 17px; line-height: 1.2; font-weight: 750; letter-spacing: -.02em; }
.app-top p { margin: 3px 0 0; color: var(--rw-muted); font-size: 12px; line-height: 1.4; }
.app-top-actions { display: flex; align-items: center; justify-content: flex-end; gap: 8px; flex-wrap: wrap; }
.ap-secure {
  display: inline-flex; align-items: center; gap: 5px;
  color: var(--rw-muted); font-size: 12px; font-weight: 650; white-space: nowrap;
}
.ap-secure .icon { width: 14px; height: 14px; }
.app-content { flex: 1; min-width: 0; min-height: 0; width: 100%; max-width: 1400px; margin: 0 auto; padding: 18px clamp(14px, 2vw, 22px) 24px; display: flex; flex-direction: column; }
.app-content.ap-home-content { max-width: 1680px; }
.rw-page { animation: rw-in .2s ease-out; }
.rw-page.ap-home-page {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}
@keyframes rw-in { from { opacity: .45; transform: translateY(4px); } to { opacity: 1; transform: none; } }
.ap-btn {
  min-height: 40px; padding: 8px 12px; border: 1px solid var(--rw-line); border-radius: 11px;
  display: inline-flex; align-items: center; justify-content: center; gap: 6px;
  background: var(--card); color: var(--rw-text); font-size: 12px; font-weight: 700; white-space: nowrap;
  transition: background .18s ease, border-color .18s ease, transform .18s ease, box-shadow .18s ease;
}
.ap-btn:hover:not(:disabled) { border-color: color-mix(in srgb, var(--accent) 42%, var(--rw-line)); background: var(--card-hover); transform: translateY(-1px); }
.ap-btn.primary { border-color: var(--rw-blue); background: var(--rw-blue); color: var(--on-accent); box-shadow: 0 8px 18px var(--accent-bg); }
.ap-btn.primary:hover:not(:disabled) { border-color: var(--accent2); background: var(--accent2); }
.ap-btn.danger { border-color: color-mix(in srgb, var(--danger) 40%, var(--rw-line)); background: var(--rw-coral-bg); color: var(--danger); }
.ap-btn.small { min-height: 34px; padding: 7px 10px; font-size: 12px; border-radius: 10px; }
.ap-btn.full { width: 100%; margin-top: 12px; }
.ap-link {
  min-height: 34px; padding: 6px 4px; border: 0; border-radius: 7px;
  display: inline-flex; align-items: center; gap: 5px; background: transparent;
  color: var(--rw-blue); font-size: 12px; font-weight: 700;
}
.ap-link:hover { text-decoration: underline; text-underline-offset: 3px; }
.ap-pill {
  min-height: 27px; padding: 4px 8px; border: 1px solid var(--rw-line); border-radius: 999px;
  display: inline-flex; align-items: center; gap: 6px; background: var(--bg2); color: var(--rw-muted);
  font-size: 11px; font-weight: 650; line-height: 1.3; white-space: nowrap;
}
.ap-pill.mint { border-color: color-mix(in srgb, var(--success) 42%, var(--rw-line)); background: var(--rw-mint-bg); color: var(--success); }
.ap-pill.amber { border-color: color-mix(in srgb, var(--warning) 42%, var(--rw-line)); background: var(--rw-amber-bg); color: var(--warning); }
.ap-pill.danger { border-color: color-mix(in srgb, var(--danger) 42%, var(--rw-line)); background: var(--rw-coral-bg); color: var(--danger); }
.ap-dot { width: 7px; height: 7px; flex: 0 0 auto; border-radius: 50%; background: var(--rw-faint); }
.ap-dot.mint { background: var(--rw-mint); box-shadow: 0 0 0 4px color-mix(in srgb, var(--success) 16%, transparent); }
.ap-dot.amber { background: var(--rw-amber); box-shadow: 0 0 0 4px color-mix(in srgb, var(--warning) 18%, transparent); }
.ap-dot.danger { background: var(--rw-coral); box-shadow: 0 0 0 4px color-mix(in srgb, var(--danger) 16%, transparent); }
.ap-section-head { min-height: 30px; display: flex; align-items: center; justify-content: space-between; gap: 10px; }
.ap-section-head h2 { margin: 0; font-size: 14px; line-height: 1.35; font-weight: 750; }
.ap-section-head > span { color: var(--rw-muted); font-size: 12px; }
.ap-section-title { min-width: 0; }
.ap-section-title h2, .ap-section-title > span { display: block; }
.ap-section-title h2 { font-size: 16px; }
.ap-section-title > span { margin-top: 3px; color: var(--rw-muted); font-size: 11px; line-height: 1.45; }
.ap-home-surface {
  /* 1 1 auto: 撑满内容区底部不留白; 三张独立卡片, 卡间用 gap 无分界线; 手机卡吸收纵向余量 */
  flex: 1 1 auto;
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  grid-template-rows: auto auto minmax(140px, 1fr);
  gap: 14px;
}
.ap-host-section {
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: 22px;
  padding: 24px 26px;
  border: 1px solid var(--rw-line);
  border-radius: 14px;
  background: var(--panel);
  box-shadow: var(--shadow);
  overflow: hidden;
}
.ap-host-main {
  min-width: 0;
  flex: 1;
  display: grid;
  grid-template-columns: auto minmax(260px, 1fr);
  align-items: center;
  align-content: center;
  gap: clamp(18px, 2vw, 30px);
}
/* 电脑/手机槽位: 同规格 svg 线性图标瓦片(大小一致、行内居中, 两区上下节奏对齐) */
.ap-device-glyph {
  width: 96px;
  aspect-ratio: 1;
  display: grid;
  place-items: center;
  border: 1px solid color-mix(in srgb, var(--accent) 30%, var(--card-border));
  border-radius: 20px;
  background: var(--accent-bg);
  color: var(--accent-text);
}
/* 图标用定值尺寸: % 高度在列向 flex+aspect-ratio 容器里会循环解析回退 svg 固有 150px(实测 360 档塌方) */
.ap-device-glyph .icon { width: 52px; height: 52px; stroke-width: 1.5; }
.ap-host-copy { min-width: 0; }
.ap-code-caption { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; margin-bottom: 7px; }
.ap-code-caption span { color: var(--rw-text); font-size: 12px; font-weight: 750; }
.ap-code-caption small { color: var(--rw-muted); font-size: 11.5px; }
.ap-host-copy .ap-own-code {
  width: 100%;
  min-height: 58px;
  margin-bottom: 14px;
  padding: 10px 14px;
  border-radius: 10px;
}
.ap-host-copy .ap-own-code b { margin-left: 0; font-size: clamp(24px, 2vw, 30px); letter-spacing: .14em; }
.ap-host-copy .ap-own-code .icon { width: 18px; height: 18px; margin-left: auto; }
.ap-host-copy .ap-actions { margin-top: 4px; }
.ap-connect-section {
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  padding: 24px;
  border: 1px solid var(--rw-line);
  border-radius: 14px;
  background: var(--panel);
  box-shadow: var(--shadow);
  overflow: hidden;
}
.ap-kicker { display: block; margin-bottom: 2px; color: var(--rw-muted); font-size: 11px; font-weight: 700; letter-spacing: .06em; }
.ap-own-code.copied { border-color: color-mix(in srgb, var(--success) 40%, var(--rw-line)); }
.ap-copied { color: var(--success); font-size: 12px; font-weight: 750; white-space: nowrap; }
.ap-quality { margin-top: 12px; }
.ap-quality-title { display: block; margin-bottom: 8px; color: var(--rw-text); font-size: 12px; font-weight: 750; }
.ap-quality-seg {
  display: flex; margin-top: 8px; padding: 3px; gap: 3px;
  border-radius: 10px; background: var(--bg2);
}
.ap-quality-seg button {
  flex: 1 1 0; min-height: 32px; padding: 5px 4px; border: 0; border-radius: 8px;
  background: transparent; color: var(--rw-muted); font-size: 12px; font-weight: 700; white-space: nowrap;
}
/* 选中凸显(2026-12-22 用户反馈: 原选中=card 底色无色彩感):
   主题强调色内环 1.5px + 10% 强调底 + 强调字色, 亮/暗主题经 --accent 系自适应 */
.ap-quality-seg button.active {
  background: var(--accent-bg);
  color: var(--accent-text);
  box-shadow: inset 0 0 0 1.5px var(--accent);
  font-weight: 800;
}
.ap-quality-desc { margin: 7px 0 0; color: var(--rw-muted); font-size: 11.5px; line-height: 1.5; }
.ap-connect-list { margin-top: 14px; max-height: 236px; overflow-y: auto; }
.ap-connect-empty {
  min-height: 120px;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 12px;
  padding: 24px 8px;
  color: var(--rw-muted);
}
/* display:grid 需在此重申: 下方 `.ap-connect-empty span{display:block}` 权重(0,1,1)更高,
   会压掉 .ap-empty-icon 的 grid 居中, 图标退化成内联基线位(左上角) */
.ap-connect-empty .ap-empty-icon { display: grid; place-items: center; flex: 0 0 auto; margin: 0; }
.ap-connect-empty b, .ap-connect-empty span { display: block; }
.ap-connect-empty b { color: var(--rw-text); font-size: 12px; }
.ap-connect-empty span { max-width: 22ch; margin-top: 4px; font-size: 11px; line-height: 1.55; }
.ap-status-row { display: flex; align-items: center; gap: 7px; margin-bottom: 14px; color: var(--rw-muted); font-size: 12px; }
.ap-own-code {
  width: 100%; min-height: 44px; margin: 0 0 13px; padding: 8px 10px;
  display: flex; align-items: center; gap: 9px; border: 1px solid color-mix(in srgb, var(--accent) 34%, var(--rw-line)); border-radius: 9px;
  background: var(--rw-blue-bg); color: var(--rw-text); text-align: left;
}
.ap-own-code span { color: var(--rw-muted); font-size: 11px; }
.ap-own-code b { margin-left: auto; color: var(--accent-text); font: 750 16px/1 var(--rw-mono); letter-spacing: .12em; }
.ap-own-code .icon { width: 14px; height: 14px; color: var(--accent-text); }
.ap-actions { display: flex; flex-wrap: wrap; gap: 8px; }
/* 六格连接码(参照图11): 逻辑输入隐藏置顶, 六格只渲染字符/焦点框;
   触控/点击任意格聚焦隐藏输入框, 保留原 v-model 与回车提交不变 */
.ap-quick-connect { margin-top: 10px; }
.ap-code-row-head { display: flex; align-items: baseline; justify-content: space-between; margin-bottom: 8px; }
.ap-code-label { color: var(--rw-text); font-size: 12px; font-weight: 750; }
.ap-code-clear { border: 0; background: none; padding: 2px 4px; color: var(--rw-blue); font-size: 12px; font-weight: 600; cursor: pointer; }
.ap-code-clear:hover { color: var(--accent-text); }
.ap-code-boxes { position: relative; display: flex; gap: 8px; cursor: text; }
.ap-code-box {
  flex: 1 1 0; height: 52px; display: grid; place-items: center;
  border: 1.5px solid var(--rw-line-strong); border-radius: 12px;
  background: var(--bg2); color: var(--rw-text);
  font: 700 22px/1 var(--rw-mono);
  transition: border-color var(--transition), box-shadow var(--transition);
}
.ap-code-box.filled { border-color: var(--rw-blue); }
.ap-code-box.focus { border-color: var(--rw-blue); box-shadow: 0 0 0 3px var(--accent-bg); }
.ap-code-box.focus:not(.filled)::after {
  content: ""; width: 1.5px; height: 24px; background: var(--rw-text);
  animation: apCodeCaret 1.1s steps(1) infinite;
}
@keyframes apCodeCaret { 50% { opacity: 0; } }
.ap-code-input {
  position: absolute; inset: 0; width: 100%; height: 100%;
  border: 0; padding: 0; background: none; color: transparent; outline: none;
  caret-color: transparent; font-size: 16px;
}
.ap-code-hint { margin: 8px 0 0; color: var(--rw-muted); font-size: 11.5px; line-height: 1.5; }
.ap-code-actions { display: flex; gap: 8px; margin-top: 12px; }
.ap-code-connect { flex: 1 1 0; min-height: 42px; font-size: 13px; }
.ap-code-cancel { min-height: 42px; padding: 7px 16px; border-radius: 10px; border: 1.5px solid var(--rw-line-strong); background: var(--bg2); color: var(--rw-text); font-size: 13px; font-weight: 600; cursor: pointer; }
.ap-code-cancel:hover { border-color: var(--rw-blue); color: var(--rw-blue); }
/* 连接状态文案区: 常驻占位 + visibility 切换(不抖高度), 消除连续点击整页抖动 */
.ap-connect-stage { min-height: 28px; margin-top: 8px; display: flex; align-items: center; gap: 10px; visibility: hidden; }
.ap-connect-stage.visible { visibility: visible; }
.ap-connect-stage span { color: var(--rw-muted); font-size: 12px; }
.ap-connect-stage .ap-link { color: var(--accent-text); font-size: 12px; cursor: pointer; }
.ap-device-list { display: grid; align-content: start; }
.ap-device-row { min-width: 0; display: flex; align-items: center; gap: 10px; padding: 10px 0; border-bottom: 1px solid var(--rw-line); }
.ap-device-row:last-child { border-bottom: 0; }
.ap-avatar {
  width: 34px; height: 34px; flex: 0 0 auto; display: grid; place-items: center; border-radius: 9px;
  background: var(--rw-blue-bg); color: var(--rw-blue); font-size: 11px; font-weight: 800;
}
.ap-device-copy { min-width: 0; flex: 1; }
.ap-device-copy b, .ap-device-copy small { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ap-device-copy b { font-size: 12px; }
.ap-device-copy small { margin-top: 2px; color: var(--rw-muted); font-size: 12px; }
.ap-empty-copy {
  min-height: 180px; display: grid; place-content: center; justify-items: center; gap: 6px;
  margin: 12px 0 8px; padding: 22px 16px; border: 1px dashed var(--rw-line); border-radius: 14px;
  background: var(--bg2);
  text-align: center; color: var(--rw-muted); font-size: 12px;
}
.ap-empty-icon {
  width: 42px; height: 42px; display: grid; place-items: center; margin-bottom: 4px;
  border-radius: 12px; background: var(--rw-blue-bg); color: var(--rw-blue);
}
.ap-empty-icon .icon { width: 20px; height: 20px; }
.ap-empty-copy b { color: var(--rw-text); font-size: 13px; }
.ap-empty-copy .ap-btn { margin-top: 6px; }
.ap-list-panel, .ap-network-panel, .ap-diag-panel, .ap-settings-panel {
  min-width: 0; border: 1px solid var(--rw-line); border-radius: 16px; background: var(--card);
}
.ap-details { margin-top: 10px; border: 1px solid var(--rw-line); border-radius: 9px; background: var(--bg2); }
.ap-details summary { padding: 10px; cursor: pointer; color: var(--rw-muted); font-size: 12px; list-style: none; }
.ap-details summary::-webkit-details-marker { display: none; }
.ap-details summary::before { content: "+"; display: inline-block; width: 15px; color: var(--rw-blue); font-weight: 800; }
.ap-details[open] summary::before { content: "−"; }
.ap-details p { margin: 0; padding: 0 11px 11px; color: var(--rw-muted); font-size: 12px; line-height: 1.65; }
.ap-inline-note { margin: 8px 0 0; color: var(--warning); font-size: 11px; line-height: 1.55; }
.ap-network-note { margin-top: 14px; padding: 11px; border: 1px solid var(--rw-line); border-radius: 9px; background: var(--bg2); color: var(--rw-muted); font-size: 12px; line-height: 1.6; }
.ap-diagnostic-metrics {
  display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 7px;
  margin: 2px 11px 11px;
}
.ap-diagnostic-metrics div { min-width: 0; padding: 8px 9px; border-radius: 8px; background: var(--bg2); }
.ap-diagnostic-metrics span, .ap-diagnostic-metrics b { display: block; }
.ap-diagnostic-metrics span { color: var(--rw-muted); font-size: 11px; }
.ap-diagnostic-metrics b { margin-top: 3px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font: 650 11px/1.4 var(--rw-mono); }
.ap-devices-grid, .ap-diag-grid { display: grid; grid-template-columns: minmax(0, 1.2fr) minmax(280px, .8fr); gap: 18px; }
.ap-list-panel, .ap-network-panel, .ap-diag-panel, .ap-settings-panel { padding: 18px; }
.ap-trust-row { display: flex; align-items: center; gap: 10px; padding: 12px 0; border-bottom: 1px solid var(--rw-line); }
.ap-trust-row:last-of-type { border-bottom: 0; }
.ap-trust-copy { min-width: 0; flex: 1; }
.ap-trust-copy b { display: flex; align-items: center; gap: 6px; font-size: 13px; }
.ap-trust-copy small { display: block; margin-top: 3px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--rw-muted); font-size: 12px; }
.badge { display: inline-flex; align-items: center; padding: 2px 6px; border: 1px solid var(--rw-line); border-radius: 99px; background: var(--bg2); color: var(--rw-muted); font-size: 11.5px; font-weight: 700; }
.ap-trust-actions { display: flex; gap: 6px; }
.ap-empty-copy button { margin-top: 5px; }
.ap-network-row { display: flex; align-items: center; gap: 10px; padding: 12px 0; border-bottom: 1px solid var(--rw-line); }
.ap-network-row:last-of-type { border-bottom: 0; }
.ap-network-row .ap-ico { width: 30px; height: 30px; flex: 0 0 auto; display: grid; place-items: center; border-radius: 7px; background: var(--rw-blue-bg); color: var(--rw-blue); }
.ap-network-row.active .ap-ico { background: var(--rw-mint-bg); color: var(--success); }
.ap-network-row .icon { width: 15px; height: 15px; }
.ap-network-row > div { min-width: 0; flex: 1; }
.ap-network-row b, .ap-network-row small { display: block; }
.ap-network-row b { font-size: 12px; }
.ap-network-row small { margin-top: 2px; color: var(--rw-muted); font-size: 11px; }
.ap-diag-card { padding: 14px 0; border-top: 1px solid var(--rw-line); }
.ap-diag-card:first-of-type { margin-top: 4px; }
.ap-diag-card.mint { border-top-color: color-mix(in srgb, var(--success) 48%, var(--rw-line)); }
.ap-diag-card.amber { border-top-color: color-mix(in srgb, var(--warning) 48%, var(--rw-line)); }
.ap-diag-card h3 { margin: 0 0 5px; display: flex; align-items: center; gap: 7px; font-size: 13px; }
.ap-diag-card p { margin: 0 0 9px; color: var(--rw-muted); font-size: 12px; line-height: 1.6; }
.ap-identity-id { min-width: 0; overflow-wrap: anywhere; font-family: var(--rw-mono); }
.ap-diag-stats { display: flex; flex-wrap: wrap; gap: 10px; color: var(--rw-muted); font: 600 11px/1.4 var(--rw-mono); }
.ap-diag-actions { display: flex; flex-wrap: wrap; gap: 7px; }
.ap-audit-list { padding: 0 11px 11px; }
.ap-audit-list > div { display: grid; grid-template-columns: 84px 94px minmax(0, 1fr) auto; align-items: center; gap: 8px; padding: 7px 0; border-top: 1px solid var(--rw-line); font-size: 11px; }
.ap-audit-list time { color: var(--rw-faint); font-family: var(--rw-mono); }
.ap-audit-list span { color: var(--rw-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ap-audit-list em { padding: 2px 5px; border-radius: 5px; background: var(--rw-mint-bg); color: var(--success); font-style: normal; }
.ap-audit-list em.error { background: var(--rw-coral-bg); color: var(--danger); }
.ap-setting-row { display: flex; align-items: flex-start; gap: 12px; padding: 12px 0; border-bottom: 1px solid var(--rw-line); }
.ap-setting-row:last-of-type { border-bottom: 0; }
.ap-setting-copy { min-width: 0; flex: 1; }
.ap-setting-copy b, .ap-setting-copy small { display: block; }
.ap-setting-copy b { font-size: 13px; }
.ap-setting-copy small { margin-top: 2px; color: var(--rw-muted); font-size: 12px; line-height: 1.5; }
.rw-state { min-height: 420px; display: grid; place-content: center; justify-items: center; padding: 36px; text-align: center; color: var(--rw-muted); }
.rw-state h2 { margin: 15px 0 5px; color: var(--rw-text); font-size: 22px; }
.rw-state p { margin: 0; max-width: 48ch; font-size: 13px; line-height: 1.7; }
.rw-spinner { width: 30px; height: 30px; border: 3px solid color-mix(in srgb, var(--text3) 28%, transparent); border-top-color: var(--rw-blue); border-radius: 50%; animation: rw-spin .8s linear infinite; }
@keyframes rw-spin { to { transform: rotate(360deg); } }
.rw-state-icon { width: 34px; height: 34px; display: grid; place-items: center; border-radius: 50%; background: var(--rw-amber-bg); color: var(--warning); font-weight: 800; }
.rw-error { margin-bottom: 14px; padding: 11px 13px; border: 1px solid color-mix(in srgb, var(--danger) 42%, var(--rw-line)); border-radius: 11px; background: var(--rw-coral-bg); color: var(--danger); font-size: 12px; }

/* 所有远程页面统一使用 CC 设置的全局皮肤 token。 */
.remote-workspace,
.main.remote-main { background: var(--bg); color: var(--text); }
.app-top {
  border-bottom-color: var(--card-border);
  background: color-mix(in srgb, var(--bg) 92%, transparent);
}
.ap-back,
.ap-btn {
  border-color: var(--card-border);
  background: var(--card);
  color: var(--text2);
}
.ap-back:hover,
.ap-btn:hover:not(:disabled) {
  border-color: color-mix(in srgb, var(--accent) 45%, var(--card-border));
  background: var(--card-hover);
  color: var(--text);
}
.ap-back:hover { color: var(--accent-text); background: var(--accent-bg); }
.ap-btn.primary {
  border-color: var(--accent);
  background: var(--accent);
  color: var(--on-accent);
  box-shadow: 0 8px 18px color-mix(in srgb, var(--accent) 22%, transparent);
}
.ap-btn.primary:hover:not(:disabled) {
  border-color: var(--accent2);
  background: var(--accent2);
}
.ap-btn.danger,
.ap-pill.danger {
  border-color: color-mix(in srgb, var(--danger) 45%, var(--card-border));
  background: var(--danger-bg);
  color: var(--danger);
}
.ap-link { color: var(--accent-text); }
.ap-pill,
.badge {
  border-color: var(--card-border);
  background: var(--bg2);
  color: var(--text2);
}
.ap-pill.mint {
  border-color: color-mix(in srgb, var(--success) 42%, var(--card-border));
  background: var(--success-bg);
  color: var(--success);
}
.ap-pill.amber {
  border-color: color-mix(in srgb, var(--warning) 42%, var(--card-border));
  background: var(--warning-bg);
  color: var(--warning);
}
.ap-dot.mint { background: var(--success); box-shadow: 0 0 0 4px color-mix(in srgb, var(--success) 16%, transparent); }
.ap-dot.amber,
.ap-dot.danger { background: var(--danger); box-shadow: 0 0 0 4px color-mix(in srgb, var(--danger) 16%, transparent); }

.ap-list-panel,
.ap-network-panel,
.ap-diag-panel,
.ap-settings-panel {
  border-color: var(--card-border);
  background: var(--card);
  box-shadow: var(--shadow);
}
.ap-host-section,
.ap-connect-section,
.ap-setting-row,
.ap-trust-row,
.ap-network-row,
.ap-device-row,
.ap-audit-list > div,
.ap-diag-card {
  border-color: var(--card-border);
}
.ap-code-box {
  border-color: var(--text3);
  background: var(--bg2);
  color: var(--text);
}
.ap-code-box.filled,
.ap-code-box.focus { border-color: var(--accent); }
.ap-code-box.focus { box-shadow: 0 0 0 3px var(--accent-bg); }
.ap-own-code,
.ap-ico,
.ap-avatar,
.ap-empty-icon {
  border-color: color-mix(in srgb, var(--accent) 34%, var(--card-border));
  background: var(--accent-bg);
  color: var(--accent-text);
}
.ap-own-code b { color: var(--accent-text); }
.ap-own-code .icon,
.ap-ico .icon,
.ap-avatar .icon,
.ap-empty-icon .icon { color: currentColor; }
.ap-network-row.active .ap-ico {
  border-color: color-mix(in srgb, var(--success) 38%, var(--card-border));
  background: var(--success-bg);
  color: var(--success);
}

.ap-status-row,
.ap-details summary { color: var(--text2); }
.ap-details,
.ap-network-note { border-color: var(--card-border); background: var(--bg2); }
.ap-details p,
.ap-network-note,
.ap-inline-note { color: var(--text2); }
.ap-inline-note { color: var(--warning); }
.ap-empty-copy {
  border-color: var(--card-border);
  background: var(--bg2);
}

.ap-diag-stats { color: var(--text2); }

.ap-device-glyph {
  border-color: color-mix(in srgb, var(--accent) 30%, var(--card-border));
  background: var(--accent-bg);
  color: var(--accent-text);
}
.ap-device-glyph .icon { color: currentColor; }

.ap-diagnostic-metrics div { background: var(--bg2); }
.ap-diag-card.mint { border-top-color: color-mix(in srgb, var(--success) 48%, var(--card-border)); }
.ap-diag-card.amber { border-top-color: color-mix(in srgb, var(--warning) 48%, var(--card-border)); }
.ap-audit-list em {
  background: var(--success-bg);
  color: var(--success);
}
.ap-audit-list em.error {
  background: var(--danger-bg);
  color: var(--danger);
}
.ap-audit-list time,
.ap-audit-list span { color: var(--text3); }

.rw-spinner {
  border-color: color-mix(in srgb, var(--text3) 28%, transparent);
  border-top-color: var(--accent);
}
.rw-state-icon { background: var(--warning-bg); color: var(--warning); }
.rw-error {
  border-color: color-mix(in srgb, var(--danger) 42%, var(--card-border));
  background: var(--danger-bg);
  color: var(--danger);
}

@media (max-width: 1100px) {
  .ap-home-surface { grid-template-columns: 1fr; grid-template-rows: auto auto auto minmax(140px, 1fr); }
  .ap-connect-section { min-height: 260px; }
}
@media (max-width: 900px) {
  .ap-devices-grid, .ap-diag-grid { grid-template-columns: 1fr; }
  .app-content.ap-home-content { max-width: 100%; }
  .rw-page.ap-home-page { min-height: 0; }
  .ap-host-main { grid-template-columns: auto minmax(220px, 1fr); }
}
@media (max-width: 620px) {
  .app-top { position: relative; min-height: 56px; padding: 9px 11px; }
  .app-top h1 { font-size: 15px; }
  .app-top p { display: none; }
  .app-top-actions > .ap-pill { transform: scale(.9); transform-origin: right center; }
  .app-content { padding: 11px 11px 24px; }
  .ap-host-section, .ap-connect-section { padding: 18px; }
  .ap-host-main { grid-template-columns: 1fr; gap: 20px; }
  .ap-host-main { gap: 18px; }
  .ap-device-glyph { justify-self: center; }
  .ap-code-caption { align-items: flex-start; flex-direction: column; gap: 3px; }
  .ap-phone-row { flex-direction: column; align-items: center; gap: 16px; }
  .ap-phone-row .ap-host-copy { width: 100%; max-width: none; }
  .ap-quality-seg button { min-height: 40px; }
  .ap-code-box { height: 48px; }
  .ap-code-connect { min-height: 44px; }
  .ap-diagnostic-metrics { grid-template-columns: 1fr 1fr; }
  .ap-audit-list > div { grid-template-columns: 80px 74px minmax(0, 1fr); }
  .ap-audit-list em { display: none; }
}
@media (max-width: 380px) {
  .app-top-actions .ap-btn { padding: 7px 9px; }
  .ap-diagnostic-metrics { grid-template-columns: 1fr; }
}
@media (max-width: 620px), (pointer: coarse) {
  .ap-btn,
  .ap-btn.small,
  .ap-link,
  .ap-back {
    min-height: 44px;
  }
  .ap-back { width: 44px; height: 44px; }
  .ap-details summary {
    min-height: 44px;
  }
  /* 触屏输入 16px: 防 iOS WebView 聚焦自动放大(隐藏输入框保持该字号) */
  .ap-code-input { font-size: 16px; }
}
@media (prefers-reduced-motion: reduce) {
  .rw-page, .rw-spinner, .ap-btn { animation: none; transition: none; }
}

.ap-phone-row { flex: 1; display: flex; align-items: center; gap: clamp(18px, 2.4vw, 26px); margin-top: 8px; }
.ap-phone-section { grid-column: 1 / -1; min-height: 0; }
.ap-devices-card {
  grid-column: 1 / -1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  padding: 18px 24px;
  border: 1px solid var(--rw-line);
  border-radius: 14px;
  background: var(--panel);
  box-shadow: var(--shadow);
  overflow: hidden;
}
.ap-phone-row .ap-host-copy { flex: 1; min-width: 0; max-width: 640px; }
.ap-muted-note { margin: 8px 0 0; color: var(--text2); font-size: 11px; line-height: 1.55; }

.ap-pill.muted { color: var(--rw-muted); border-color: var(--rw-line); background: var(--panel); }
.ap-dot.muted { background: var(--rw-muted); }
</style>
