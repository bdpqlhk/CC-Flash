<script>
import { reactive } from "vue";

// App.vue shares this state through the lazy mirror import, even after the view unmounts.
export const captureDraft = reactive({ pending: null, active: false, saving: false, message: "" });
</script>

<script setup>
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useComponents } from "../app/useComponents.js";
import { componentProgress } from "../app/useComponentProgress.js";
import { translateEngineMessage } from "../app/engineMessages.js";

const props = defineProps({
  previewMirror: { type: Boolean, default: false },
});
const emit = defineEmits(["toast", "back"]);

const QUALITY_KEY = "ccflash-phone-mirror-quality";
const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
const previewMode = computed(() => props.previewMirror || !isTauri);
const loading = ref(true);
const busy = ref("");
const error = ref("");
// 组件区(手动按需下载): 引擎/ADB/HDC/鸿蒙/iPhone 无线五组, 缺组件的功能被后端
// 拦下并指引到这里; 下载按钮一次点击安装, 之后离线可用。
const {
  downloading: componentDownloading,
  download: downloadComponent,
  featureRequirements,
  downloadGroups,
} = useComponents({ invoke });
// 功能触发组件确认框(2026-12-24 用户选定): 功能入口被缺组件拦下时弹框,
// 只列该功能缺的组; 勾选下载完成后自动续做原操作。查询失败不拦功能,
// 由后端既有的拦截报错兜底。
const componentGate = ref(null); // { missing, totalBytes, checked, pending }
const componentGateBusy = ref(false);
async function ensureFeatureComponents(feature, action) {
  if (!isTauri) { await action(); return; }
  let requirements = null;
  try { requirements = await featureRequirements(feature); } catch (_) { await action(); return; }
  const missing = (requirements?.missing || []).filter(group => group.supported !== false);
  if (!missing.length) { await action(); return; }
  componentGate.value = {
    missing,
    totalBytes: requirements.totalBytes || 0,
    checked: Object.fromEntries(missing.map(group => [group.id, true])),
    pending: action,
  };
}
const gateDownloadSize = computed(() => {
  const gate = componentGate.value;
  if (!gate) return 0;
  return gate.missing
    .filter(group => group.supported !== false && gate.checked[group.id])
    .reduce((sum, group) => sum + (group.totalBytes || 0), 0);
});
async function confirmComponentGate() {
  const gate = componentGate.value;
  if (!gate || componentGateBusy.value) return;
  const ids = gate.missing
    .filter(group => gate.checked[group.id])
    .map(group => group.id);
  componentGateBusy.value = true;
  try {
    await downloadGroups(ids);
    componentGate.value = null;
    await gate.pending();
  } catch (reason) {
    toast(`组件下载失败：${reason?.message || reason}。可重试或取消后稍后再试。`, "error");
  } finally {
    componentGateBusy.value = false;
  }
}
// 下载进度进对话框本体(确认框开着时全局 toast 被遮罩挡住, "下载中…"无百分比)
const gateProgressPct = computed(() => componentProgress.value?.pct ?? 0);
const gateProgressLabel = computed(() => componentProgress.value?.label ?? "");
const startElapsed = ref(0);
const inventory = ref({
  available: false,
  adbPath: null,
  adbError: null,
  scrcpyAvailable: false,
  devices: [],
  wirelessServices: [],
  providers: [],
});
const selectedKey = ref("");
const quality = ref(readQuality());
const session = ref(null);
const sessionDevice = ref(null);
// 多会话池(2026-12-21 方案A): sessionId → {session, device, peer, stream, dotModel, status}
// 后端每台设备各自持续推流; 前端只把"当前预览"的一轨绑到 <video>, 切换设备仅换绑不停止,
// 只有停止按钮才结束对应会话。激活的会话从池中摘出(park/activate 对称)。
const sessionPool = new Map();
let activeEntry = null;
function findPoolByDevice(key) {
  for (const entry of sessionPool.values()) {
    if (deviceKey(entry.device) === key) return entry;
  }
  return null;
}
async function bindStream(entry) {
  await nextTick();
  if (disposed || activeEntry !== entry || !entry.stream || !video.value) return;
  video.value.srcObject = entry.stream;
  captureStreamReady.value = true;
  void video.value.play().catch(() => {});
}
function parkActiveIntoPool() {
  if (activeEntry && session.value) {
    Object.assign(activeEntry, {
      session: session.value, device: sessionDevice.value,
      dotModel: dotModel.value, status: runtimeStatus.value,
      pin: airplayPin.value, receiving: airplayReceiving.value, receiver: airplayReceiverName.value,
    });
    sessionPool.set(activeEntry.id, activeEntry);
  }
  clearLocalMirrorSession();
}
function activatePoolEntry(entry) {
  sessionPool.delete(entry.id);
  activeEntry = entry;
  peer = entry.peer;
  dotModel.value = entry.dotModel;
  session.value = entry.session;
  quality.value = entry.session.quality || quality.value;
  sessionDevice.value = entry.device;
  runtimeStatus.value = entry.status;
  airplayPin.value = entry.pin;
  airplayReceiving.value = entry.receiving;
  airplayReceiverName.value = entry.receiver;
  error.value = "";
  void bindStream(entry);
}
const runtimeStatus = ref(null);
const showMirrorPreview = ref(false);
const pairingOpen = ref(false);
const androidPairMode = ref("qr");
const androidHelpOpen = ref(false);
const androidQrState = ref("idle");
const androidQrPayload = ref("");
const androidQrImage = ref("");
const androidQrName = ref("");
const androidQrSecret = ref("");
const androidQrAddress = ref("");
const androidQrMessage = ref("");
const harmonyOpen = ref(false);
const harmonyAddress = ref("");
const harmonyMessage = ref("");
const harmonyFailed = ref(false);
const guideOpen = ref(false);
const guidePlatform = ref("iphone");
const airplayOpen = ref(false);
const airplayMode = ref("start");
const airplayStarting = ref(false);
const airplayError = ref("");
const airplayReceiverName = ref("");
const airplayReceiving = ref(false);
const airplayPin = ref("");
const diagnosticsOpen = ref(false);
const diagnostics = ref(null);
const mirrorPage = ref(null);
const componentGateOpen = computed(() => !!componentGate.value);
const openDialogs = [componentGateOpen, pairingOpen, guideOpen, airplayOpen, harmonyOpen, diagnosticsOpen];
const hasOpenDialog = computed(() => openDialogs.some((dialog) => dialog.value));
const video = ref(null);
const stage = ref(null);
// 窗口全屏(壳内走 Tauri 窗口全屏, 规避 WKWebView 元素全屏的 transient activation 限制)
const appFullscreen = ref(false);
const elementFullscreen = ref(false);
// 全屏背景: 柔和渐变(录屏讲解风), 两层叠加(光斑+线性渐变)避免纯色
const FS_BG_CHOICES = [
  "radial-gradient(120% 120% at 18% 12%, #f4f7ff 0%, rgba(244,247,255,0) 55%), linear-gradient(135deg, #e9edf9 0%, #dde3f6 48%, #e9def5 100%)",
  "radial-gradient(120% 120% at 82% 14%, #fff4e3 0%, rgba(255,244,227,0) 55%), linear-gradient(135deg, #faf0e2 0%, #f5e3cd 52%, #f2dbd5 100%)",
  "radial-gradient(120% 120% at 22% 85%, #e7f6f0 0%, rgba(231,246,240,0) 55%), linear-gradient(135deg, #e9f5ef 0%, #dcece6 50%, #d7e9ef 100%)",
  "radial-gradient(120% 120% at 78% 82%, #fbeef2 0%, rgba(251,238,242,0) 55%), linear-gradient(135deg, #f8ecf0 0%, #f2dfe8 50%, #e6def2 100%)",
];
const fullscreenBg = ref((() => {
  try {
    const saved = localStorage.getItem("pm-fs-bg");
    return FS_BG_CHOICES.includes(saved) ? saved : FS_BG_CHOICES[0];
  } catch (e) { return FS_BG_CHOICES[0]; }
})());
let unlistenFsResize = null;
const fullscreenActive = computed(() => appFullscreen.value || elementFullscreen.value);
const stageStyle = computed(() => {
  // --pm-fs-bg 两态都注入: 普通模式经它作用于视频黑边区(工具栏更换背景按钮,
  // 2026-12-21 用户要求普通/全屏都能换背景), 全屏再铺满整个 stage
  const vars = { "--pm-fs-bg": fullscreenBg.value };
  return fullscreenActive.value ? { background: fullscreenBg.value, ...vars } : vars;
});

function handleFullscreenChange() {
  elementFullscreen.value = !!document.fullscreenElement;
}

function cycleFullscreenBg() {
  const list = FS_BG_CHOICES;
  const next = list[(list.indexOf(fullscreenBg.value) + 1) % list.length];
  fullscreenBg.value = next;
  try { localStorage.setItem("pm-fs-bg", next); } catch (e) { /* 存储不可用忽略 */ }
}

function exitFullscreen() {
  if (inShell()) {
    void (async () => {
      try {
        const { getCurrentWindow } = await import("@tauri-apps/api/window");
        await getCurrentWindow().setFullscreen(false);
        appFullscreen.value = false;
      } catch (reason) {
        toast(reason?.message || "退出全屏失败", "error");
      }
    })();
    return;
  }
  if (document.fullscreenElement) void document.exitFullscreen();
}
const keyboardCapture = ref(null);
// 点击动效: 在画面上标出本次注入点击的落点(用户要求"知道点击了哪里")
const ripples = ref([]);
let rippleSeq = 0;
function spawnRipple(clientX, clientY) {
  const el = stage.value;
  if (!el) return;
  const rect = el.getBoundingClientRect();
  const id = ++rippleSeq;
  ripples.value.push({ id, x: clientX - rect.left, y: clientY - rect.top });
  setTimeout(() => {
    ripples.value = ripples.value.filter((r) => r.id !== id);
  }, 550);
}
// 系统光标隐藏/恢复: WKWebView 对 CSS cursor:none 支持不可靠(CSS 隐藏不掉 mac 十字光标,
// 用户看到"光标+圆点"两个指针), 改用 tauri 原生 setCursorVisible——
// 进操控画面隐藏 mac 光标, AssistiveTouch 圆点即唯一光标(2026-12-21 实锤修正)
let stageCursorHidden = false;
// 输入响应超时定时器集合: 组件卸载时统一清除, 防卸载后 reject 触发无主拒绝
const pendingInputTimers = new Set();
async function setStageCursorVisible(visible) {
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().setCursorVisible(visible);
    stageCursorHidden = !visible;
  } catch (e) { /* 光标 API 失败静默: CSS cursor:none 兜底 */ }
}
function videoCursorEnter() {
  // 仅相对指针会话(iPhone/ESP32)隐藏 mac 光标(圆点=唯一光标);
  // 绝对触控会话(安卓/鸿蒙)保留光标——没有圆点跟随, 藏了就没法瞄准
  if (relativePointer.value && controlSupported.value && !stageCursorHidden) void setStageCursorVisible(false);
}
function videoCursorLeave() {
  if (stageCursorHidden) void setStageCursorVisible(true);
}
const phoneTextOpen = ref(false);
const phoneTextValue = ref("");
const phoneTextInput = ref(null);
const phoneTextAnchor = ref(null);
const recording = ref(false);
const recordingStopping = ref(false);
const recordingSeconds = ref(0);
const recordingSize = ref(0);
const recordingMime = ref("");
const recordingError = ref("");
const captureStreamReady = ref(false);
const pairForm = reactive({
  address: "",
  code: "",
  connectAddress: "",
});

let peer = null;
let unlistenStatus = null;
let disposed = false;
let scanEpoch = 0;
let previewScene = "";
let stoppingSessionId = "";
let androidQrEpoch = 0;
let androidQrTimer = null;
let mediaRecorder = null;
let recordingChunks = [];
let recordingStartedAt = 0;
let recordingTimer = null;
let recordingLimitTimer = null;
let recordingFinalizeTimer = null;
let inputQueue = [];
let inputInFlight = false;
// "繁忙"错误的重试簿记: 按事件对象计数(WeakMap, 事件出队/换会话后自动回收),
// 超过上限丢弃 —— 防手机端持续繁忙时事件永久占队首(drainInputQueue)
const inputBusyRetries = new WeakMap();
const INPUT_BUSY_RETRY_LIMIT = 5;
let pointerId = null;
let lastPointerPoint = null; // 相对指针的增量原点(离开画面即置空, 回来重新起步)
let pointerMoveEvent = null;
let pointerMoveFrame = 0;
let wheelEvent = null;
let wheelTimer = null;
let composing = false;
let heldKeys = new Map();
let startTimer = null;
let telemetryTimer = null;
let telemetryInFlight = false;
let dialogTrigger = null;

const RECORDING_MAX_SECONDS = 30 * 60;
const RECORDING_MAX_BYTES = 1024 * 1024 * 1024;

const devices = computed(() => inventory.value.devices || []);
function deviceKey(device) {
  if (!device?.serial) return "";
  return `${device.platform || "unknown"}:${device.serial}`;
}
const selectedDevice = computed(() =>
  devices.value.find((device) => deviceKey(device) === selectedKey.value)
  || devices.value[0]
  || null,
);
const selectedDeviceKey = computed(() => deviceKey(sessionDevice.value || selectedDevice.value));
const activeDevice = computed(() => sessionDevice.value || selectedDevice.value);
const pairingServices = computed(() =>
  (inventory.value.wirelessServices || []).filter((item) => item.kind === "pairing"),
);
const connectServices = computed(() =>
  (inventory.value.wirelessServices || []).filter((item) => item.kind === "connect"),
);
const savedHarmonyConnections = computed(() => {
  const values = devices.value
    .filter((device) => device.platform === "harmony" && device.transport === "hdc-wireless")
    .map((device) => device.serial);
  return [...new Set(values)].filter(Boolean).slice(0, 8);
});
const state = computed(() =>
  runtimeStatus.value?.state
  || session.value?.state
  || (busy.value === "start" ? "starting" : "idle"),
);
const streaming = computed(() =>
  state.value === "streaming" && !!session.value,
);
const canStart = computed(() =>
  !!selectedDevice.value?.status && selectedDevice.value.status === "ready"
  && !busy.value && !loading.value,
);
const controlCapabilities = computed(() => session.value?.control || {
  available: false,
  pointer: false,
  keyboard: false,
  text: false,
  detail: "",
});
const controlSupported = computed(() =>
  streaming.value && controlCapabilities.value.available === true && controlCapabilities.value.pointer === true,
);
// 相对位移指针(ESP32): 圆点=光标, 事件走位移增量直通而非绝对坐标
const relativePointer = computed(() => controlCapabilities.value?.relative === true);
const controlDetail = computed(() =>
  controlCapabilities.value.detail || "当前设备未提供电脑操控通道",
);
const recordingSupported = computed(() =>
  streaming.value
  && typeof window !== "undefined"
  && typeof window.MediaRecorder === "function"
  && captureStreamReady.value,
);
const toolAvailable = computed(() =>
  inventory.value.available === true
  || (inventory.value.providers || []).some((provider) => provider.available === true),
);
const toolError = computed(() => {
  const unavailable = (inventory.value.providers || [])
    .filter((provider) => provider.available !== true && provider.error)
    .map((provider) => provider.error);
  return inventory.value.adbError
    || unavailable[0]
    || "未检测到可用的手机投屏组件";
});
const shownWidth = computed(() => runtimeStatus.value?.width || session.value?.width || 0);
const shownHeight = computed(() => runtimeStatus.value?.height || session.value?.height || 0);
const shownFps = computed(() => runtimeStatus.value?.fps || session.value?.fps || 0);
const firstFrame = computed(() =>
  runtimeStatus.value?.firstFrameMs ?? session.value?.firstFrameMs ?? null,
);
const shownBitrate = computed(() =>
  Number(runtimeStatus.value?.bitrateBps ?? session.value?.bitrateBps ?? 0),
);
const shownFrameInterval = computed(() =>
  Number(runtimeStatus.value?.frameIntervalMs ?? session.value?.frameIntervalMs ?? 0),
);
const adaptiveStatus = computed(() =>
  runtimeStatus.value?.adaptive || session.value?.adaptive || null,
);
const adaptiveBadge = computed(() => {
  const adaptive = adaptiveStatus.value;
  if (!adaptive) return null;
  if (adaptive.switching) return { tone: "switching", label: "切换中" };
  if (adaptive.state === "degraded") return { tone: "degraded", label: "已降档" };
  if (adaptive.state === "recovering") return { tone: "recovering", label: "回升中" };
  if (adaptive.state === "unsupported") return null;   // 固定画质设备不展示徽章(用户实锤)
  return { tone: "steady", label: "自适应 · 稳定" };
});
const ADAPTIVE_STEP_LABELS = {
  base: "基础档",
  "frame-rate": "帧率调整",
  bitrate: "码率调整",
  resolution: "分辨率调整",
};
// 链路质量(浏览器 getStats 同次上报): 解释自适应为何降档; 浏览器不提供的字段不展示。
// tooltip 给全量(含 0 丢包), 页脚只挑有信息量的(延迟, 以及非零的丢包/卡顿)。
const linkStatus = computed(() => runtimeStatus.value?.link || session.value?.link || null);
function linkParts(link, verbose) {
  const parts = [];
  const rtt = Number(link?.rttMs) || 0;
  const loss = Number(link?.lossPermille) || 0;
  const freezes = Number(link?.freezes) || 0;
  if (rtt > 0) parts.push(`延迟 ${Math.round(rtt)} ms`);
  if (verbose || loss > 0) parts.push(`丢包 ${(loss / 10).toFixed(1)}%`);
  if (freezes > 0) parts.push(`卡顿 ${freezes} 次`);
  return parts;
}
const linkTitle = computed(() => (linkStatus.value ? linkParts(linkStatus.value, true).join(" · ") : ""));
const linkInline = computed(() => (linkStatus.value ? linkParts(linkStatus.value, false).join(" · ") : ""));
const adaptiveTitle = computed(() => {
  const adaptive = adaptiveStatus.value;
  if (!adaptive) return "";
  const level = Number(adaptive.level) || 0;
  const stepLabel = ADAPTIVE_STEP_LABELS[adaptive.step];
  const bitrate = formatBitrate(adaptive.targetBitrate);
  const reason = adaptive.reason
    || (adaptive.supported ? "网络与解码稳定" : "当前设备保持固定画质");
  return [
    `当前档位：${adaptive.label || "—"}（第 ${level + 1} 档${stepLabel ? ` · ${stepLabel}` : ""}）`,
    `目标帧率：${adaptive.targetFps || 0} FPS`,
    `目标码率：${bitrate || "—"}`,
    linkTitle.value ? `链路：${linkTitle.value}` : null,
    `原因：${reason}`,
    `关键帧请求：${adaptive.keyframeRequests ?? 0} 次`,
  ].filter(Boolean).join("\n");
});
const diagPlatformHint = ref("");
// 诊断上下文平台: 有活动设备随设备; 无设备时取打开诊断的入口提示(iPhone 卡传 airplay),
// 都没有则为空 —— 不再默认显示安卓信息(2026-12-24 用户指正)
const diagPlatform = computed(() => activeDevice.value?.platform || diagPlatformHint.value || providerDiagnostics.value?.platform || "");
const providerDiagnostics = computed(() => {
  const platform = diagPlatform.value;
  return (diagnostics.value?.providers || []).find((provider) => provider.platform === platform)
    || {};
});
const statusText = computed(() => {
  const value = state.value;
  if (value === "starting") return "正在启动";
  if (value === "capturing") {
    return activeDevice.value?.transport === "airplay" ? "等待 iPhone 连接" : "正在接收画面";
  }
  if (value === "streaming") return "投屏中";
  if (value === "failed") return "连接失败";
  if (value === "released") return "已停止";
  return activeDevice.value?.status === "ready" ? "设备就绪" : "等待设备";
});
const startingMirror = computed(() => busy.value === "start" || state.value === "starting");
const startProgressText = computed(() => {
  const backendProgress = runtimeStatus.value?.progressText;
  if (backendProgress) return backendProgress;
  const device = activeDevice.value;
  if (device?.platform === "harmony") {
    return `正在启动鸿蒙采集组件，首次连接通常需要 10–30 秒，请保持手机解锁。已等待 ${startElapsed.value} 秒。`;
  }
  if (device?.platform === "ios") {
    return `正在准备 iPhone 画面采集，首次连接可能需要在手机上确认授权。已等待 ${startElapsed.value} 秒。`;
  }
  if (device?.platform === "airplay") {
    return `正在启动 AirPlay 无线接收与视频桥，请稍候。已等待 ${startElapsed.value} 秒。`;
  }
  return `正在启动加密采集与安全控制通道，请保持手机解锁。已等待 ${startElapsed.value} 秒。`;
});

function readQuality() {
  try {
    const value = localStorage.getItem(QUALITY_KEY);
    if (value === "speed" || value === "balanced" || value === "sharp") return value;
  } catch (e) {}
  return "balanced";
}

function saveQuality(value) {
  try { localStorage.setItem(QUALITY_KEY, value); } catch (e) {}
}

function toast(message, type = "info", ms) {
  emit("toast", message, type, ms);
}

function transportLabel(device) {
  if (device?.transport === "usb") return "USB 有线";
  if (device?.transport === "adb-wireless") return "ADB 无线";
  if (device?.transport === "hdc-wireless") return "HDC 无线";
  if (device?.transport === "airplay") return "无线屏幕镜像";
  if (device?.platform === "harmony") return "HDC 连接";
  return "无线连接";
}

function deviceModelLabel(device) {
  if (device?.transport === "airplay") return "";
  const model = device?.model?.trim() || "";
  return /^iOS Device$/i.test(model) ? "" : model;
}

function deviceSystemLabel(device) {
  const version = device?.systemVersion?.trim();
  if (version) return version;
  if (device?.platform === "ios") return "iOS";
  if (device?.platform === "harmony") return "HarmonyOS";
  return "Android";
}

function deviceMetaLabel(device) {
  if (!device) return "";
  return [deviceModelLabel(device), deviceSystemLabel(device), transportLabel(device)]
    .filter(Boolean)
    .join(" · ");
}

function deviceStatusSuffix(device) {
  if (device?.status === "unauthorized") return "待授权";
  if (device?.status && device.status !== "ready") return "已断开";
  return "";
}

function deviceCardMetaLabel(device) {
  const meta = deviceMetaLabel(device);
  const status = deviceStatusSuffix(device);
  return status ? `${meta} · ${status}` : meta;
}

// 诊断上下文平台相关的组件组(与功能触发映射同口径): iPhone 行不出现 ADB/HDC/鸿蒙
// 与后端功能映射同口径: USB iPhone 采集依赖内嵌资源(iPhone-capture), 不依赖 AirPlay 无线组件
const diagComponentIds = computed(() => ({
  android: ["engine", "adb"],
  ios: ["engine"],
  airplay: ["engine", "airplay"],
  harmony: ["engine", "hdc", "harmony"],
}[diagPlatform.value] || ["engine"]));
function componentState(id) {
  const group = (diagnostics.value?.components || []).find(item => item.id === id);
  if (!group) return "未知";
  if (group.supported === false) return "当前平台不可用";
  if (!group.installed) return "未安装（使用功能时按提示下载）";
  const date = typeof group.installedAt === "string" ? ` · ${group.installedAt.replace(" (UTC)", "")} 下载` : "";
  return `已安装${date}`;
}
const engineDiagText = computed(() => {
  const engine = diagnostics.value?.engine;
  if (!engine) return "未知";
  if (!engine.installed) return "未安装（使用功能时按提示下载）";
  const date = typeof engine.installedAt === "string" ? ` · ${engine.installedAt.replace(" (UTC)", "")} 下载` : "";
  return `已安装（v${engine.version}${date}）`;
});

function providerStatus(platform) {
  return (inventory.value.providers || []).find((provider) => provider.platform === platform);
}

function providerAvailable(platform) {
  const status = providerStatus(platform);
  if (status) return status.available === true;
  if (platform === "android") return inventory.value.scrcpyAvailable === true;
  return devices.value.some((device) => device.platform === platform);
}

// iPhone 卡显隐: 能力未知(首次扫描进行中, providers 还没返回)时显示置灰态,
// 确认可用/不可用后才定形 —— 不可用(精简包未含组件/二进制缺失)整卡隐藏, 与鸿蒙卡"常显置灰"统一
const airplayCardShown = computed(() => {
  const status = providerStatus("airplay");
  if (status) return status.available === true;
  return loading.value;
});

function normalizeResult(result, fallback) {
  if (!result || typeof result !== "object") throw new Error(fallback);
  if (result.ok === false) throw new Error(result.error || fallback);
  return result;
}

function fixtureInventory(scene) {
  const hasDevice = scene !== "empty";
  const platform = scene === "iphone" ? "ios" : scene === "harmony" ? "harmony" : "android";
  const name = platform === "ios" ? "iPhone" : platform === "harmony" ? "华为 KEE-AL00" : "Xiaomi 17 Pro Max";
  const model = platform === "android" ? "2509FPN0BC" : platform === "harmony" ? "KEE-AL00" : "iPhone17,1";
  const systemVersion = platform === "android" ? "Android 16" : platform === "harmony" ? "HarmonyOS 7.0.0.111" : "iOS";
  const serial = platform === "ios" ? "preview-iphone" : platform === "harmony" ? "192.168.31.42:37123" : "preview-pixel-8";
  return {
    available: true,
    adbPath: "Android SDK Platform-Tools",
    adbError: null,
    scrcpyAvailable: true,
    providers: [
      { platform: "android", available: true, error: null },
      { platform: "ios", available: true, error: null },
      { platform: "harmony", available: true, error: null },
      { platform: "airplay", available: true, error: null },
    ],
    devices: hasDevice ? [{
      serial,
      name,
      model,
      systemVersion,
      platform,
      transport: platform === "harmony" ? "hdc-wireless" : "usb",
      status: "ready",
      detail: null,
    }] : [],
    wirelessServices: scene === "pair" ? [{
      name: "Pixel-8",
      address: "192.168.31.42:37129",
      kind: "pairing",
    }, {
      name: "Pixel-8",
      address: "192.168.31.42:40517",
      kind: "connect",
    }] : [],
  };
}

async function scan() {
  const epoch = ++scanEpoch;
  loading.value = true;
  error.value = "";
  if (previewMode.value) {
    const scene = new URLSearchParams(location.search).get("scene") || previewScene || "ready";
    previewScene = scene;
    inventory.value = fixtureInventory(scene);
    selectedKey.value = deviceKey(inventory.value.devices[0]);
    pairingOpen.value = scene === "pair";
    loading.value = false;
    if (scene === "streaming") {
      showMirrorPreview.value = true;
      await startMirror();
    }
    return true;
  }
  try {
    // 门面 invoke 加超时竞速: 后端扫描挂起时 loading 永真、canStart 恒 false
    // (2027-01-01 深检 P2; 同文件 doStartMirror 已有 45s 竞速同款)
    const result = normalizeResult(
      await Promise.race([
        invoke("phone_mirror_scan_cmd"),
        new Promise((_, reject) =>
          setTimeout(() => reject(new Error("设备检测超时，请重新检测或检查连接线")), 45_000),
        ),
      ]),
      "手机设备检测失败",
    );
    if (epoch !== scanEpoch || disposed) return false;
    inventory.value = result.inventory || {};
    if (!devices.value.some((device) => deviceKey(device) === selectedKey.value)) {
      selectedKey.value = deviceKey(devices.value[0]);
    }
    if (!devices.value.length && !activeEntry) showMirrorPreview.value = false;
    return true;
  } catch (reason) {
    if (epoch === scanEpoch && !disposed) error.value = reason?.message || String(reason);
    return false;
  } finally {
    if (epoch === scanEpoch) loading.value = false;
  }
}

async function retryInterruptedMirror() {
  if (busy.value || loading.value) return;
  const device = activeDevice.value;
  if (device?.transport === "airplay") return startAirplayReceiver();
  // iPhone/Android 中断重试 = 直接重拉会话（此前安卓走 scan() 只刷后台列表，页面无变化，像"没反应"——
  // 与 iOS 同一实锤，2026-12-31 用户复现）。设备已不在就绪列表(USB 断开)时先重扫给出可见原因，
  // 不再静默穿过 doStartMirror 的 status 门槛。
  if (device?.platform === "ios" || device?.platform === "android") {
    if (device.status !== "ready") return scan();
    await startMirror(device);
    // 刚失败的会话存在停止收尾竞态窗口(后端 TOCTOU 兜底报"会话已被停止"):
    // 旧会话 stop 与新会话 start 并发时新会话会被摘除 —— 延迟后自动重试一次,
    // 仍失败则把最终原因交给页面展示, 不无限循环
    if (state.value === "failed" && !disposed) {
      await new Promise((resolve) => setTimeout(resolve, 1200));
      if (state.value === "failed" && !busy.value && !loading.value && !disposed) {
        return startMirror(device);
      }
    }
    return;
  }
  if (device?.platform !== "harmony") return scan();
  const key = deviceKey(device);
  if (!(await scan())) return;
  if (deviceKey(activeDevice.value) !== key || state.value !== "failed") return;
  const current = devices.value.find((item) => deviceKey(item) === key && item.status === "ready");
  if (!current) {
    error.value = "当前鸿蒙设备未连接，请确认调试连接后重试。";
    return;
  }
  await startMirror(current);
}

function selectDevice(device) {
  const key = deviceKey(device);
  if (!key || busy.value || disposed) return;
  selectedKey.value = key;
  error.value = "";
  if (activeEntry && key === deviceKey(sessionDevice.value)) return;
  parkActiveIntoPool();
  const existing = findPoolByDevice(key);
  if (existing) activatePoolEntry(existing);
}

function openDevicePreview(device) {
  if (!device?.serial || busy.value) return;
  showMirrorPreview.value = true;
  selectDevice(device);
}

function backToConnections() {
  if (busy.value) return;
  // 多会话: 返回连接方式页不停会话(全部保持推流, 2026-12-21 方案A), 挂起当前预览
  parkActiveIntoPool();
  showMirrorPreview.value = false;
}

async function waitIceComplete(connection, timeoutMs = 2500) {
  if (connection.iceGatheringState === "complete") return;
  await new Promise((resolve) => {
    const timer = setTimeout(done, timeoutMs);
    function done() {
      clearTimeout(timer);
      connection.removeEventListener("icegatheringstatechange", changed);
      resolve();
    }
    function changed() {
      if (connection.iceGatheringState === "complete") done();
    }
    connection.addEventListener("icegatheringstatechange", changed);
  });
}

function clearLocalMirrorSession() {
  phoneTextOpen.value = false;
  phoneTextValue.value = "";
  airplayPin.value = "";
  airplayReceiving.value = false;
  airplayReceiverName.value = "";
  releaseInput();
  void stopRecording();
  activeEntry = null;
  peer = null;
  session.value = null;
  sessionDevice.value = null;
  runtimeStatus.value = null;
  if (video.value) video.value.srcObject = null;
  captureStreamReady.value = false;
}

function stopBackend(sessionId) {
  if (sessionId) void invoke("phone_mirror_stop_cmd", { sessionId }).catch(() => {});
}

function disposeEntry(entry) {
  if (!entry || entry.closed) return;
  entry.closed = true;
  if (entry === activeEntry) clearLocalMirrorSession();
  else sessionPool.delete(entry.id);
  if (entry.peer) {
    entry.peer.ontrack = entry.peer.onconnectionstatechange = null;
    entry.peer.close();
  }
  if (entry.preview) entry.stream?.getTracks().forEach(track => track.stop());
  else if (entry.id !== stoppingSessionId) stopBackend(entry.id);
}

function failEntry(entry, message) {
  if (entry.closed || entry.id === stoppingSessionId) return;
  const foreground = entry === activeEntry;
  const device = sessionDevice.value;
  disposeEntry(entry);
  if (!foreground) return;
  sessionDevice.value = device;
  runtimeStatus.value = { state: "failed", error: message };
  error.value = message;
}

function stopStartTimer() {
  if (startTimer) clearInterval(startTimer);
  startTimer = null;
  startElapsed.value = 0;
}

function beginStartTimer() {
  stopStartTimer();
  const started = Date.now();
  startTimer = setInterval(() => {
    startElapsed.value = Math.floor((Date.now() - started) / 1000);
  }, 250);
}

async function startMirror(deviceOverride = null) {
  const device = deviceOverride || selectedDevice.value;
  if (disposed || !device || device.status !== "ready" || busy.value) return;
  // 功能触发组件门控: 缺组件先弹确认框(只列该功能缺的), 装完自动续做
  const feature = device.platform === "android" ? "mirror-android"
    : device.platform === "harmony" ? "mirror-harmony"
    : device.platform === "ios" ? "mirror-ios" : "mirror-airplay";
  await ensureFeatureComponents(feature, () => doStartMirror(device));
}

async function doStartMirror(deviceOverride = null) {
  const device = deviceOverride || selectedDevice.value;
  if (disposed || !device || device.status !== "ready" || busy.value) return;
  selectDevice(device);
  if (activeEntry) return;
  const entry = { device, preview: previewMode.value, pendingControlEvents: new Map() };
  activeEntry = entry;
  sessionDevice.value = device;
  busy.value = "start";
  beginStartTimer();
  try {
    dotModel.value = { x: 0.5, y: 0.5 };
    if (entry.preview) return await startPreviewSession(entry);
    const createdPeer = new RTCPeerConnection({ iceServers: [], bundlePolicy: "max-bundle" });
    entry.peer = peer = createdPeer;
    createdPeer.ontrack = (event) => {
      if (disposed || entry.closed) return;
      // 低延迟: 压掉接收端 jitter buffer 默认缓冲(20-60ms), 本机/局域网链路稳定无需大缓冲
      // Safari/WKWebView 16.4+ 支持, 旧内核无此属性(try 忽略零风险)
      try {
        if (event.receiver && typeof event.receiver.jitterBufferTarget === "number") {
          event.receiver.jitterBufferTarget = 0;
        }
      } catch (e) { /* 不支持则保持默认 */ }
      entry.stream = event.streams[0] || new MediaStream([event.track]);
      if (entry === activeEntry) void bindStream(entry);
    };
    createdPeer.onconnectionstatechange = () => {
      if (disposed || entry.closed) return;
      if (["failed", "disconnected"].includes(createdPeer.connectionState)) {
        failEntry(entry, "视频连接已断开，请重新开始投屏");
      }
    };
    let timeoutId = null;
    const startRequest = invoke("phone_mirror_start_cmd", {
      platform: device.platform,
      serial: device.serial,
      quality: quality.value,
    });
    let startTimedOut = false;
    const timeout = new Promise((_, reject) => {
      timeoutId = setTimeout(() => {
        startTimedOut = true;
        reject(new Error("手机投屏启动超时。请保持手机解锁后重新检测设备再试。"));
      }, 45_000);
    });
    void startRequest
      .then((result) => {
        if (startTimedOut) stopBackend(result?.session?.sessionId);
      })
      .catch(() => {});
    let rawResult;
    try {
      rawResult = await Promise.race([startRequest, timeout]);
    } finally {
      if (timeoutId) clearTimeout(timeoutId);
    }
    if (entry !== activeEntry) return stopBackend(rawResult?.session?.sessionId);
    entry.id = rawResult?.session?.sessionId;
    const result = normalizeResult(rawResult, "无法开始手机投屏");
    if (!entry.id) throw new Error("投屏会话 ID 缺失");
    session.value = result.session;
    const scannedName = device.name?.trim();
    const sessionName = result.session?.deviceName?.trim();
    sessionDevice.value = {
      ...device,
      name: scannedName || sessionName || "手机",
    };
    airplayPin.value = result.session?.airplayPin || "";
    const pending = entry.pendingControlEvents.get(entry.id);
    if (pending) statusFromEvent(pending);
    if (entry !== activeEntry) return;
    await createdPeer.setRemoteDescription({ type: "offer", sdp: result.offer });
    if (entry !== activeEntry) return;
    const answer = await createdPeer.createAnswer();
    if (entry !== activeEntry) return;
    await createdPeer.setLocalDescription(answer);
    if (entry !== activeEntry) return;
    await waitIceComplete(createdPeer);
    if (entry !== activeEntry) return;
    normalizeResult(
      await invoke("phone_mirror_answer_cmd", {
        sessionId: entry.id,
        sdp: createdPeer.localDescription?.sdp || "",
      }),
      "无法完成视频协商",
    );
  } catch (reason) {
    if (activeEntry !== entry) return;
    disposeEntry(entry);
    error.value = reason?.message || String(reason);
  } finally {
    entry.pendingControlEvents.clear();
    stopStartTimer();
    busy.value = "";
  }
}

async function startPreviewSession(entry) {
  entry.id = `preview:${deviceKey(entry.device)}`;
  session.value = {
    sessionId: entry.id,
    serial: activeDevice.value?.serial || "preview-pixel-8",
    deviceName: activeDevice.value?.name || "Pixel 8",
    quality: quality.value,
    state: "streaming",
    width: 1080,
    height: 2400,
    fps: 28,
    firstFrameMs: 1380,
    control: activeDevice.value?.transport === "airplay"
      ? {
          available: false,
          pointer: false,
          keyboard: false,
          text: false,
          detail: "AirPlay 无线投屏当前仅支持观看，不支持电脑操控",
        }
      : {
          available: true,
          pointer: true,
          keyboard: true,
          text: true,
          detail: null,
        },
  };
  runtimeStatus.value = {
    sessionId: entry.id,
    state: "streaming",
    width: 1080,
    height: 2400,
    fps: 28,
    decodedFrames: 218,
    firstFrameMs: 1380,
    bitrateBps: 6_400_000,
    frameIntervalMs: 36,
    droppedFrames: 0,
    link: { rttMs: 0, lossPermille: 0, freezes: 0 },
    adaptive: {
      supported: false,
      state: "unsupported",
      level: 0,
      baseLevel: 0,
      targetFps: 28,
      targetBitrate: 6_400_000,
      maxDimension: 0,
      label: "原画",
      step: "base",
      reason: "预览模式不启用自适应",
      switching: false,
      waitingKeyframe: false,
      keyframeRequests: 0,
      transitions: 0,
    },
    error: null,
  };
  const canvas = document.createElement("canvas");
  canvas.width = 540;
  canvas.height = 1200;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.fillStyle = "#f4f6fa";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.fillStyle = "#15191f";
  ctx.font = "700 44px -apple-system, BlinkMacSystemFont, sans-serif";
  ctx.fillText("9:41", 34, 58);
  ctx.font = "700 48px -apple-system, BlinkMacSystemFont, sans-serif";
  ctx.fillText("周末去哪里？", 34, 142);
  ctx.fillStyle = "#7b8390";
  ctx.font = "24px -apple-system, BlinkMacSystemFont, sans-serif";
  ctx.fillText("附近 12 个值得去的地方", 34, 184);
  const card = ctx.createLinearGradient(34, 230, 506, 520);
  card.addColorStop(0, "#f5d8b8");
  card.addColorStop(0.55, "#cbded7");
  card.addColorStop(1, "#a9c8e1");
  ctx.fillStyle = card;
  ctx.beginPath();
  ctx.roundRect(34, 230, 472, 300, 24);
  ctx.fill();
  ctx.fillStyle = "#ffffff";
  ctx.beginPath();
  ctx.roundRect(34, 566, 472, 170, 20);
  ctx.fill();
  ctx.fillStyle = "#e5e9ef";
  ctx.beginPath();
  ctx.roundRect(58, 596, 330, 16, 8);
  ctx.roundRect(58, 630, 220, 16, 8);
  ctx.fill();
  entry.stream = canvas.captureStream(30);
  await bindStream(entry);
}

async function stopMirror(showMessage = true) {
  const entry = activeEntry;
  if (!entry) return true;
  if (stoppingSessionId) return false;
  if (!entry.id || entry.preview) {
    disposeEntry(entry);
    return true;
  }
  const ownsBusy = !busy.value;
  if (ownsBusy) busy.value = "stop";
  stoppingSessionId = entry.id;
  try {
    if (recording.value) await stopRecording();
    const result = await invoke("phone_mirror_stop_cmd", { sessionId: entry.id });
    if (result?.ok === false) throw new Error(result.error || "停止投屏失败");
    disposeEntry(entry);
    return true;
  } catch (reason) {
    if (showMessage && activeEntry === entry) error.value = reason?.message || String(reason);
    return false;
  } finally {
    stoppingSessionId = "";
    if (ownsBusy && busy.value === "stop") busy.value = "";
  }
}

async function changeQuality(value) {
  if (value === quality.value || busy.value) return;
  const previous = quality.value;
  quality.value = value;
  saveQuality(value);
  if (!session.value) return;
  if (previewMode.value) {
    session.value = { ...session.value, quality: value };
    return;
  }
  const device = activeDevice.value;
  const stopped = await stopMirror(false);
  if (stopped && !disposed && device) {
    await startMirror(device);
  } else if (!stopped) {
    // 停止失败(会话未终结): 回退选择器到实际仍在生效的旧画质,
    // 否则 UI 与推流错位且再点新档被 "value === quality" 短路(P3-5)
    quality.value = previous;
    saveQuality(previous);
  }
}

// 壳内(WKWebView)不支持 blob 链接的 download 属性——会以 UUID 裸名落盘且无扩展名;
// 对话框选路径 + save_binary_file_cmd 分块写入。浏览器环境保持 <a download>。
async function saveBlobOnShell(blob, defaultPath, filterName, extensions) {
  const { save } = await import("@tauri-apps/plugin-dialog");
  const path = await save({ title: "保存投屏捕获", defaultPath, filters: [{ name: filterName, extensions }] });
  if (!path) return { ok: false, canceled: true };
  const CHUNK = 1_572_864;
  const STEP = 0x8000;
  let exportId = null;
  const step = async (mode, chunkBase64 = "", expectedBytes = null) => {
    const result = await invoke("save_binary_file_cmd", {
      path,
      chunkBase64,
      mode,
      exportId,
      expectedBytes,
    });
    if (!result?.ok) throw new Error(result?.error || "保存失败");
    return result;
  };
  try {
    ({ exportId } = await step("begin", "", blob.size));
    for (let offset = 0; offset < blob.size; offset += CHUNK) {
      const slice = new Uint8Array(await blob.slice(offset, offset + CHUNK).arrayBuffer());
      let binary = "";
      for (let i = 0; i < slice.length; i += STEP) {
        binary += String.fromCharCode(...slice.subarray(i, i + STEP));
      }
      await step("append", btoa(binary));
    }
    await step("commit");
    exportId = null;
    return { ok: true, path };
  } finally {
    if (exportId != null) await step("abort").catch(() => {});
  }
}

function inShell() {
  return typeof window !== "undefined" && !!window.__TAURI_INTERNALS__;
}

function captureStamp() {
  return new Date().toISOString().replaceAll(":", "-");
}

function screenshot() {
  const source = video.value;
  if (!source?.videoWidth) return;
  const canvas = document.createElement("canvas");
  canvas.width = source.videoWidth;
  canvas.height = source.videoHeight;
  canvas.getContext("2d")?.drawImage(source, 0, 0);
  canvas.toBlob((blob) => {
    if (!blob) return;
    const name = `CC-Flash-${captureStamp()}.png`;
    if (inShell()) {
      void saveBlobOnShell(blob, name, "PNG 图片", ["png"]).then((r) => {
        if (r.ok) toast("截图已保存");
      }).catch((reason) => toast(`截图保存失败：${reason?.message || reason}`, "error"));
      return;
    }
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = name;
    link.style.display = "none";
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }, "image/png");
}

function videoPoint(clientX, clientY, clamp = false) {
  const source = video.value;
  if (!source?.videoWidth || !source?.videoHeight) return null;
  const rect = source.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return null;
  const scale = Math.min(rect.width / source.videoWidth, rect.height / source.videoHeight);
  const visibleWidth = source.videoWidth * scale;
  const visibleHeight = source.videoHeight * scale;
  const x = (clientX - rect.left - (rect.width - visibleWidth) / 2) / visibleWidth;
  const y = (clientY - rect.top - (rect.height - visibleHeight) / 2) / visibleHeight;
  if (!clamp && (x < 0 || x > 1 || y < 0 || y > 1)) return null;
  return {
    x: Math.max(0, Math.min(1, x)),
    y: Math.max(0, Math.min(1, y)),
    width: source.videoWidth,
    height: source.videoHeight,
  };
}

function compactInputQueue() {
  const next = [];
  for (const event of inputQueue) {
    const previous = next[next.length - 1];
    if (event.kind === "touch" && event.phase === "move"
        && previous?.kind === "touch" && previous.phase === "move") {
      next[next.length - 1] = event;
    } else {
      next.push(event);
    }
  }
  let excess = Math.max(0, next.length - 96);
  for (let index = 0; index < next.length && excess > 0;) {
    if (next[index].kind === "touch" && next[index].phase === "move") {
      next.splice(index, 1);
      excess -= 1;
    } else {
      index += 1;
    }
  }
  inputQueue = next;
}

function queueInput(event) {
  if (!controlSupported.value || !session.value?.sessionId || previewMode.value) return false;
  inputQueue.push(event);
  compactInputQueue();
  void drainInputQueue(session.value.sessionId);
  return true;
}

async function drainInputQueue(sessionId) {
  if (inputInFlight) return;
  inputInFlight = true;
  try {
    while (inputQueue.length) {
      const currentSession = session.value?.sessionId;
      if (!currentSession || currentSession !== sessionId) {
        inputQueue = [];
        break;
      }
      const event = inputQueue.shift();
      try {
        normalizeResult(
          // 5s 超时(遍A中2): 设备侧 socket 挂起时 inputInFlight 恒 true,
          // 电脑操控手机整体失效且零反馈——超时按失败计入重试/丢弃逻辑
          (() => {
            // 12-27 深检 L9(复核 E 转正): 超时定时器句柄入集合, 删除挂在 race 结果上
            // (settle 即清); 组件卸载时 onUnmounted 遍历 clear 真正悬挂的定时器。
            let inputTimer = 0;
            const attempt = Promise.race([
              invoke("phone_mirror_input_cmd", { sessionId, event }),
              new Promise((_, reject) => {
                inputTimer = setTimeout(() => reject(new Error("输入响应超时")), 5000);
                pendingInputTimers.add(inputTimer);
              }),
            ]);
            void attempt.finally(() => {
              if (inputTimer) { pendingInputTimers.delete(inputTimer); inputTimer = 0; }
            });
            return attempt;
          })(),
          "电脑操控手机失败",
        );
        inputBusyRetries.delete(event);   // 送达成功: 清掉重试计数(WeakMap 无泄漏面)
      } catch (reason) {
        const message = reason?.message || String(reason);
        const isMove = event.kind === "touch" && event.phase === "move";
        if (!isMove && message.includes("繁忙") && session.value?.sessionId === sessionId) {
          // "繁忙"重试必须有上限: 手机端持续繁忙时该事件会永远占住队首,
          // 后续输入全部堵死且无任何反馈。超限丢弃并明确告知用户。
          const retries = (inputBusyRetries.get(event) || 0) + 1;
          if (retries > INPUT_BUSY_RETRY_LIMIT) {
            inputBusyRetries.delete(event);
            toast("手机端繁忙，该操作未送达", "error");
            continue;
          }
          inputBusyRetries.set(event, retries);
          inputQueue.unshift(event);
          compactInputQueue();
          await new Promise((resolve) => setTimeout(resolve, 20));
          continue;
        }
        if (!isMove) {
          toast(message, "error");
        }
      }
    }
  } finally {
    inputInFlight = false;
    if (inputQueue.length && session.value?.sessionId) {
      void drainInputQueue(session.value.sessionId);
    }
  }
}

function sendKey(code, down, meta = 0) {
  return queueInput({ kind: "key", code, down, meta });
}

function releaseInput(clearQueue = true) {
  if (pointerMoveFrame) cancelAnimationFrame(pointerMoveFrame);
  pointerMoveFrame = 0;
  pointerMoveEvent = null;
  pointerId = null;
  lastPointerPoint = null;
  if (stageCursorHidden) void setStageCursorVisible(true); // 会话结束恢复系统光标
  heldKeys.clear();
  if (wheelTimer) clearTimeout(wheelTimer);
  wheelTimer = null;
  wheelEvent = null;
  if (clearQueue) inputQueue = [];
  if (!previewMode.value && !stoppingSessionId && session.value?.sessionId && controlSupported.value) {
    inputQueue.push({ kind: "reset" });
    void drainInputQueue(session.value.sessionId);
  }
}

// 相对指针模式的圆点模型位置(手机归一化坐标): 所有下发增量在此累加,
// 是"点击实际落点"的最佳估计 → 点击动效画在这里而非 Mac 光标处
const dotModel = ref({ x: 0.5, y: 0.5 });
function dotModelToStage() {
  const v = video.value, s = stage.value;
  if (!v?.videoWidth || !s) return null;
  const vr = v.getBoundingClientRect(), sr = s.getBoundingClientRect();
  const scale = Math.min(vr.width / v.videoWidth, vr.height / v.videoHeight);
  const visW = v.videoWidth * scale, visH = v.videoHeight * scale;
  return {
    x: vr.left - sr.left + (vr.width - visW) / 2 + dotModel.value.x * visW,
    y: vr.top - sr.top + (vr.height - visH) / 2 + dotModel.value.y * visH,
  };
}

// 投屏区内锁定鼠标(Pointer Lock): 点击画面进入——光标隐藏且无法移出画面,
// 位移全量直通圆点; 按 ESC 退出(浏览器标准行为)。锁定即"合成单一光标"的完全体。
const pointerLocked = ref(false);
async function requestMirrorPointerLock() {
  const v = video.value;
  if (!v || !relativePointer.value || document.pointerLockElement === v) return;
  try {
    const result = v.requestPointerLock?.({ unadjustedMovement: false });
    if (result && typeof result.then === "function") await result;
  } catch (e) { /* 不支持/被拒: 退回普通跟随模式 */ }
}
const handlePointerLockChange = () => {
  const locked = document.pointerLockElement && document.pointerLockElement === video.value;
  pointerLocked.value = !!locked;
  if (!locked) lastPointerPoint = null; // 解锁后重置增量原点
};
document.addEventListener("pointerlockchange", handlePointerLockChange);

function pointerDown(event) {
  if (!controlSupported.value || event.button === 1) return;
  const point = videoPoint(event.clientX, event.clientY);
  if (!point) return;
  event.preventDefault();
  if (phoneTextOpen.value) phoneTextOpen.value = false;
  if (event.button === 2) {
    if (activeDevice.value?.platform !== "ios") {
      sendKey(4, true);
      sendKey(4, false);
    }
    return;
  }
  if (event.button !== 0 || pointerId !== null) return;
  pointerId = event.pointerId;
  try { event.currentTarget.setPointerCapture?.(event.pointerId); } catch (e) {}
  if (event.pointerType !== "touch") {
    keyboardCapture.value?.focus({ preventScroll: true });
  }
  if (relativePointer.value) {
    // 相对指针: 圆点已随增量跟随到位, 按键无需坐标(合成单一光标的关键)
    lastPointerPoint = point;
    queueInput({ kind: "pointer_button", down: true });
    const at = dotModelToStage();
    if (at) spawnRipple(at.x, at.y); // 动效画在圆点实际落点
    void requestMirrorPointerLock(); // 点击进入锁定: 鼠标不再移出画面
  } else {
    queueInput({ kind: "touch", phase: "down", ...point });
    spawnRipple(event.clientX, event.clientY);
  }
}

function pointerMove(event) {
  if (!controlSupported.value) return;
  // Pointer Lock 中: movementX/Y 就是纯位移, 按视频缩放比换算成手机点
  if (document.pointerLockElement && document.pointerLockElement === video.value) {
    const rect = video.value?.getBoundingClientRect();
    const point = videoPoint(event.clientX, event.clientY, true);
    if (!rect || rect.width <= 0 || !point) return;
    const dx = event.movementX * (point.width / rect.width);
    const dy = event.movementY * (point.height / rect.height);
    if (dx || dy) {
      pointerMoveEvent = { kind: "pointer_delta", dx, dy };
      dotModel.value = {
        x: Math.max(0, Math.min(1, dotModel.value.x + dx / point.width)),
        y: Math.max(0, Math.min(1, dotModel.value.y + dy / point.height)),
      };
    }
    if (pointerMoveFrame) return;
    pointerMoveFrame = requestAnimationFrame(() => {
      pointerMoveFrame = 0;
      if (pointerMoveEvent) queueInput(pointerMoveEvent);
      pointerMoveEvent = null;
    });
    return;
  }
  const dragging = pointerId !== null && pointerId === event.pointerId;
  if (!dragging && pointerId !== null) return;
  const point = videoPoint(event.clientX, event.clientY, true);
  if (!point) {
    // 离开画面: 丢弃增量原点, 回来时从新位置起步(否则一次跨屏跳变)
    lastPointerPoint = null;
    return;
  }
  if (relativePointer.value) {
    // 位移增量直通: 悬浮与拖动同路, 按键状态由 down/up 承载
    if (lastPointerPoint) {
      const dx = (point.x - lastPointerPoint.x) * point.width;
      const dy = (point.y - lastPointerPoint.y) * point.height;
      if (dx || dy) {
        pointerMoveEvent = { kind: "pointer_delta", dx, dy };
        dotModel.value = {
          x: Math.max(0, Math.min(1, dotModel.value.x + dx / point.width)),
          y: Math.max(0, Math.min(1, dotModel.value.y + dy / point.height)),
        };
      }
    }
    lastPointerPoint = point;
  } else {
    if (!dragging) return; // 绝对触控无悬浮事件
    pointerMoveEvent = { kind: "touch", phase: "move", ...point };
  }
  if (pointerMoveFrame) return;
  pointerMoveFrame = requestAnimationFrame(() => {
    pointerMoveFrame = 0;
    if (pointerMoveEvent) queueInput(pointerMoveEvent);
    pointerMoveEvent = null;
  });
}

function pointerUp(event) {
  if (pointerId !== event.pointerId) return;
  if (pointerMoveFrame) cancelAnimationFrame(pointerMoveFrame);
  pointerMoveFrame = 0;
  pointerMoveEvent = null;
  pointerId = null;
  lastPointerPoint = null;
  if (relativePointer.value) {
    queueInput({ kind: "pointer_button", down: false });
  } else {
    const point = videoPoint(event.clientX, event.clientY, true);
    if (point) queueInput({ kind: "touch", phase: "up", ...point });
    else releaseInput(false);
  }
}

function pointerCancel() {
  const wasRelative = relativePointer.value && pointerId !== null;
  releaseInput(false);
  if (wasRelative) return; // 相对指针: reset(r) 已全释放, 无绝对取消事件可发
  queueInput({
    kind: "touch",
    phase: "cancel",
    x: 0,
    y: 0,
    width: video.value?.videoWidth || 1,
    height: video.value?.videoHeight || 1,
  });
}

function pointerLost(event) {
  if (pointerId === null || pointerId !== event.pointerId) return;
  pointerCancel();
}

function wheel(event) {
  if (!controlSupported.value) return;
  const point = videoPoint(event.clientX, event.clientY);
  if (!point) return;
  event.preventDefault();
  event.stopPropagation();
  const factor = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? 300 : 1;
  const previous = wheelEvent || { horizontal: 0, vertical: 0 };
  wheelEvent = {
    kind: "scroll",
    ...point,
    horizontal: Math.max(-16, Math.min(16, previous.horizontal - event.deltaX * factor / 90)),
    vertical: Math.max(-16, Math.min(16, previous.vertical - event.deltaY * factor / 90)),
  };
  if (wheelTimer) return;
  wheelTimer = setTimeout(() => {
    wheelTimer = null;
    if (wheelEvent) queueInput(wheelEvent);
    wheelEvent = null;
  }, 120);
}

const keyCodes = {
  Backspace: 67,
  Delete: 112,
  Enter: 66,
  Escape: 4,
  Tab: 61,
  ArrowUp: 19,
  ArrowDown: 20,
  ArrowLeft: 21,
  ArrowRight: 22,
  Home: 122,
  End: 123,
  PageUp: 92,
  PageDown: 93,
};

function keyboardKey(event, down) {
  if (!controlSupported.value || !controlCapabilities.value.keyboard) return;
  if (composing || event.isComposing) return;
  event.stopPropagation();
  if (activeDevice.value?.platform === "ios" && event.key === "Escape") {
    event.preventDefault();
    if (down) {
      releaseInput(false);
      event.currentTarget.blur();
    }
    return;
  }
  if (!down) {
    const held = heldKeys.get(event.code);
    if (held) {
      event.preventDefault();
      heldKeys.delete(event.code);
      sendKey(held.code, false, held.meta);
      return;
    }
  }
  const lower = event.key.toLowerCase();
  if ((event.metaKey || event.ctrlKey) && lower === "v") return;
  if ((event.metaKey || event.ctrlKey) && ["a", "c", "x", "z"].includes(lower)) {
    event.preventDefault();
    const code = 29 + lower.charCodeAt(0) - 97;
    if (down) heldKeys.set(event.code, { code, meta: 4096 });
    sendKey(code, down, 4096);
    return;
  }
  const code = keyCodes[event.key];
  if (code === undefined) return;
  event.preventDefault();
  const meta = event.shiftKey ? 1 : 0;
  if (down) heldKeys.set(event.code, { code, meta });
  sendKey(code, down, meta);
}

const PHONE_TEXT_LIMIT = 4096;   // 与可见输入框 maxlength 同口径
function commitKeyboardInput(event) {
  if (!controlSupported.value || !controlCapabilities.value.text || composing || event.isComposing) return;
  const value = event.currentTarget.value;
  if (!value) return;
  // 隐藏捕获框无 maxlength: 超长文本(如整段剪贴板)按上限截断, 防任意大小 IPC 载荷
  const text = value.length > PHONE_TEXT_LIMIT ? value.slice(0, PHONE_TEXT_LIMIT) : value;
  if (value.length > PHONE_TEXT_LIMIT) toast(`输入过长，已截断至前 ${PHONE_TEXT_LIMIT} 字`, "info", 3200);
  queueInput({ kind: "text", text });
  event.currentTarget.value = "";
}

function pasteIntoPhone(event) {
  if (!controlSupported.value || !controlCapabilities.value.text) return;
  event.preventDefault();
  event.stopPropagation();
  let text = event.clipboardData?.getData("text/plain") || "";
  if (text.length > PHONE_TEXT_LIMIT) {
    text = text.slice(0, PHONE_TEXT_LIMIT);
    toast(`粘贴内容过长，已截断至前 ${PHONE_TEXT_LIMIT} 字`, "info", 3200);
  }
  if (text) queueInput({ kind: "text", text });
  event.currentTarget.value = "";
}

function focusPhoneKeyboard() {
  if (!controlSupported.value || !controlCapabilities.value.text) return;
  if (phoneTextOpen.value) {
    phoneTextOpen.value = false;
    return;
  }
  phoneTextOpen.value = true;
  void nextTick(() => phoneTextInput.value?.focus({ preventScroll: true }));
}

function closePhoneText() {
  phoneTextOpen.value = false;
  phoneTextValue.value = "";
}

function submitPhoneText() {
  const text = phoneTextValue.value;
  if (!text || !controlSupported.value || !controlCapabilities.value.text) return;
  if (previewMode.value) {
    closePhoneText();
    toast("预览模式：文字输入通道已就绪");
    return;
  }
  if (queueInput({ kind: "text", text })) {
    closePhoneText();
    toast("文字已发送到手机", "success");
  }
}

function phoneTextEnter(event) {
  if (composing || event.isComposing) return;
  event.preventDefault();
  submitPhoneText();
}

function handleDocumentPointerDown(event) {
  if (phoneTextOpen.value && !phoneTextAnchor.value?.contains(event.target)) {
    closePhoneText();
  }
}

function chooseRecordingMime() {
  if (typeof window === "undefined" || typeof window.MediaRecorder !== "function") return "";
  const candidates = [
    "video/mp4;codecs=avc1.42E01E",
    "video/mp4",
    "video/webm;codecs=vp9",
    "video/webm;codecs=vp8",
    "video/webm",
  ];
  return candidates.find((value) => window.MediaRecorder.isTypeSupported?.(value)) || "";
}

function recordingClock() {
  const total = Math.max(0, recordingSeconds.value);
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

function formatBytes(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function formatBitrate(bps) {
  const value = Number(bps);
  if (!Number.isFinite(value) || value <= 0) return "";
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)} Mbps`;
  if (value >= 1_000) return `${Math.round(value / 1_000)} kbps`;
  return `${Math.round(value)} bps`;
}

function stopTelemetryTimer() {
  if (telemetryTimer) clearInterval(telemetryTimer);
  telemetryTimer = null;
}

// 选中的 candidate-pair 的 RTT(getStats 以秒为单位 → 毫秒); 没有可用配对返回 0 = 不可用
function pickPairRttMs(pairs, transport) {
  let pair = null;
  const selected = transport?.selectedCandidatePairId;
  if (selected) pair = pairs.get(selected) || null;
  if (!pair) {
    for (const candidate of pairs.values()) {
      if (candidate?.state !== "succeeded") continue;
      if (!pair || (candidate.nominated === true && pair.nominated !== true)) pair = candidate;
    }
  }
  const rtt = Number(pair?.currentRoundTripTime);
  return Number.isFinite(rtt) && rtt > 0 ? Math.round(rtt * 1000) : 0;
}

async function collectPeerTelemetry(connection) {
  if (!connection || typeof connection.getStats !== "function") return null;
  const stats = await connection.getStats();
  let report = null;
  let transport = null;
  const pairs = new Map();
  stats.forEach((entry) => {
    if (entry?.type === "candidate-pair") {
      pairs.set(entry.id, entry);
      return;
    }
    if (entry?.type === "transport") {
      transport = entry;
      return;
    }
    if (entry?.type !== "inbound-rtp") return;
    if (entry.kind !== "video" && entry.mediaType !== "video") return;
    report = entry;
  });
  if (!report) return null;
  const num = (value) => (Number.isFinite(value) ? value : 0);
  return {
    framesReceived: num(report.framesReceived),
    framesDecoded: num(report.framesDecoded),
    framesDropped: num(report.framesDropped),
    bytesReceived: num(report.bytesReceived),
    // 网络层: 丢包(规范允许回落, 截 0)/冻结次数与时长(仅 Chromium)/ICE RTT;
    // 浏览器不提供的字段为 0, 后端按"不可用"跳过对应判定。
    packetsReceived: num(report.packetsReceived),
    packetsLost: Math.max(0, Math.round(num(report.packetsLost))),
    freezes: num(report.freezeCount),
    freezeMs: Math.round(num(report.totalFreezesDuration) * 1000),
    rttMs: pickPairRttMs(pairs, transport),
  };
}

async function reportTelemetryTick() {
  if (disposed || previewMode.value || telemetryInFlight) return;
  const connection = peer;
  const sessionId = session.value?.sessionId;
  if (!connection || !sessionId || state.value !== "streaming") return;
  telemetryInFlight = true;
  try {
    const report = await collectPeerTelemetry(connection);
    // getStats 返回前会话可能已切换或停止，只有同一连接/会话才上报。
    if (!report || disposed || previewMode.value) return;
    if (peer !== connection || session.value?.sessionId !== sessionId) return;
    await invoke("phone_mirror_telemetry_cmd", {
      sessionId,
      framesReceived: report.framesReceived,
      framesDecoded: report.framesDecoded,
      framesDropped: report.framesDropped,
      bytesReceived: report.bytesReceived,
      packetsReceived: report.packetsReceived,
      packetsLost: report.packetsLost,
      freezes: report.freezes,
      freezeMs: report.freezeMs,
      rttMs: report.rttMs,
    });
  } catch (e) {
    // 遥测仅用于自适应反馈，失败静默且不影响投屏。
  } finally {
    telemetryInFlight = false;
  }
}

function clearRecordingTimers() {
  if (recordingTimer) clearInterval(recordingTimer);
  if (recordingLimitTimer) clearTimeout(recordingLimitTimer);
  if (recordingFinalizeTimer) clearTimeout(recordingFinalizeTimer);
  recordingTimer = null;
  recordingLimitTimer = null;
  recordingFinalizeTimer = null;
}

function resetRecordingState() {
  clearRecordingTimers();
  recording.value = false;
  recordingStopping.value = false;
  recordingSeconds.value = 0;
  recordingSize.value = 0;
  recordingStartedAt = 0;
  mediaRecorder = null;
  captureDraft.active = false;
}

async function savePendingRecording() {
  const pending = captureDraft.pending;
  if (!pending || captureDraft.saving) return;
  captureDraft.saving = true;
  captureDraft.message = "";
  try {
    const result = await saveBlobOnShell(pending.blob, pending.name, "录屏视频", [pending.extension]);
    if (result.canceled) {
      captureDraft.message = "已取消保存，可重试或丢弃。";
    } else {
      captureDraft.pending = null;
      toast(`录屏已保存（${formatBytes(pending.blob.size)}）`);
    }
  } catch (reason) {
    captureDraft.message = `保存失败：${reason?.message || reason}。可重试或丢弃。`;
  } finally {
    captureDraft.saving = false;
  }
}

function discardPendingRecording() {
  if (captureDraft.saving) return;
  captureDraft.pending = null;
  captureDraft.message = "";
}

function finalizeRecording() {
  if (!mediaRecorder) return;
  const type = recordingMime.value || recordingChunks[0]?.type || "video/webm";
  const blob = new Blob(recordingChunks, { type });
  recordingChunks = [];
  resetRecordingState();
  if (!blob.size) {
    if (recordingError.value) toast(recordingError.value, "error");
    else toast("本次录屏没有收到有效画面，请确认投屏正常后重试", "error");
    return;
  }
  const extension = type.includes("mp4") ? "mp4" : "webm";
  const name = `CC-Flash-Phone-${captureStamp()}.${extension}`;
  if (inShell()) {
    captureDraft.pending = { blob, name, extension };
    if (!disposed) void savePendingRecording();
    return;
  }
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.style.display = "none";
  document.body.appendChild(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 2000);
  toast(recordingError.value || `录屏已保存（${formatBytes(blob.size)}）`, recordingError.value ? "info" : "success");
}

async function startRecording() {
  if (captureDraft.pending || captureDraft.active || !recordingSupported.value) {
    if (!recordingSupported.value) {
      toast("当前系统或视频流不支持录屏", "error");
    }
    return;
  }
  const stream = video.value?.srcObject;
  if (!(stream instanceof MediaStream) || !stream.getVideoTracks().some((track) => track.readyState === "live")) {
    toast("视频画面尚未就绪，暂时不能录屏", "error");
    return;
  }
  captureDraft.active = true;
  recordingError.value = "";
  recordingChunks = [];
  recordingSize.value = 0;
  try {
    const preferred = chooseRecordingMime();
    const recorder = preferred
      ? new MediaRecorder(stream, { mimeType: preferred })
      : new MediaRecorder(stream);
    mediaRecorder = recorder;
    recordingMime.value = recorder.mimeType || preferred || "video/webm";
    recorder.ondataavailable = (event) => {
      if (mediaRecorder !== recorder || !event.data?.size) return;
      recordingChunks.push(event.data);
      recordingSize.value += event.data.size;
      if (recordingSize.value > RECORDING_MAX_BYTES) {
        recordingError.value = "录屏文件已达到 1 GiB 上限，已自动停止";
        void stopRecording();
      }
    };
    recorder.onerror = () => {
      if (mediaRecorder !== recorder) return;
      // event.error.message 是浏览器英文原文, 直接透出像软件坏了: 统一映射为
      // 可读文案; 已录制内容仍由 onstop→finalizeRecording 保存
      recordingError.value = "录屏组件异常，已停止录屏";
      toast(recordingError.value, "error");
      void stopRecording();
    };
    recorder.onstop = () => {
      if (mediaRecorder === recorder) finalizeRecording();
    };
    recorder.start(1000);
    recording.value = true;
    recordingStartedAt = Date.now();
    recordingSeconds.value = 0;
    recordingTimer = setInterval(() => {
      recordingSeconds.value = Math.floor((Date.now() - recordingStartedAt) / 1000);
    }, 1000);
    recordingLimitTimer = setTimeout(() => {
      recordingError.value = "录屏已达到 30 分钟上限，已自动停止";
      void stopRecording();
    }, RECORDING_MAX_SECONDS * 1000);
  } catch (reason) {
    resetRecordingState();
    recordingError.value = reason?.message || String(reason);
    toast(`无法开始录屏：${recordingError.value}`, "error");
  }
}

async function stopRecording() {
  if (!mediaRecorder || recordingStopping.value) return;
  recordingStopping.value = true;
  clearRecordingTimers();
  try {
    if (mediaRecorder.state === "recording") {
      try { mediaRecorder.requestData(); } catch (e) {}
    }
    if (mediaRecorder.state !== "inactive") mediaRecorder.stop();
    recordingFinalizeTimer = setTimeout(finalizeRecording, 2000);
  } catch (reason) {
    recordingError.value = reason?.message || "停止录屏失败";
    finalizeRecording();
  }
}

function toggleRecording() {
  if (recording.value) void stopRecording();
  else void startRecording();
}

async function toggleFullscreen() {
  if (inShell()) {
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const win = getCurrentWindow();
      const target = !appFullscreen.value;
      await win.setFullscreen(target);
      appFullscreen.value = target;
    } catch (reason) {
      toast(reason?.message || "无法切换全屏", "error");
    }
    return;
  }
  // 浏览器: 元素全屏, 必须在用户手势内同步调用(避免 transient activation 失效)
  const el = stage.value;
  if (!el) return;
  try {
    if (document.fullscreenElement) {
      await document.exitFullscreen();
    } else if (el.requestFullscreen) {
      await el.requestFullscreen();
    } else if (el.webkitRequestFullscreen) {
      el.webkitRequestFullscreen();
    }
  } catch (reason) {
    toast(reason?.message || "无法进入全屏", "error");
  }
}

function openGuide() {
  guidePlatform.value = "iphone";
  guideOpen.value = true;
}

function openAirplay(mode = "start") {
  airplayMode.value = mode;
  airplayOpen.value = true;
}

async function startAirplayReceiver() {
  await ensureFeatureComponents("mirror-airplay", () => doStartAirplayReceiver());
}

async function doStartAirplayReceiver() {
  if (disposed || busy.value || airplayStarting.value || !providerAvailable("airplay")) return;
  if (session.value && sessionDevice.value?.transport === "airplay") {
    airplayOpen.value = false;
    showMirrorPreview.value = true;
    return;
  }
  airplayStarting.value = true;
  airplayError.value = "";
  airplayPin.value = "";
  const device = {
    serial: "receiver",
    name: "iPhone 无线投屏",
    model: "AirPlay",
    systemVersion: "AirPlay",
    platform: "airplay",
    transport: "airplay",
    status: "ready",
    detail: null,
  };
  try {
    showMirrorPreview.value = true;
    await startMirror(device);
    if (disposed) return;
    if (!session.value) {
      airplayOpen.value = true;
      airplayError.value = error.value || "AirPlay 无线接收启动失败";
      showMirrorPreview.value = false;
      return;
    }
    airplayReceiverName.value = previewMode.value ? "CC Flash - 预览 Mac" : session.value.deviceName || "CC Flash";
    airplayOpen.value = false;
  } catch (reason) {
    airplayOpen.value = true;
    airplayError.value = reason?.message || String(reason);
    showMirrorPreview.value = false;
  } finally {
    airplayStarting.value = false;
  }
}

function openAirplayDiagnostics() {
  airplayOpen.value = false;
  void loadDiagnostics("airplay");
}

async function openPairing(service = null) {
  await ensureFeatureComponents("android-pair", () => doOpenPairing(service));
}

function doOpenPairing(service = null) {
  if (service) {
    androidPairMode.value = "code";
    selectPairing(service);
  } else {
    androidPairMode.value = "qr";
    void startAndroidQr();
  }
  pairingOpen.value = true;
}

function selectPairing(service) {
  pairForm.address = service.address;
  const ip = service.address.split(":")[0];
  const match = connectServices.value.find((item) => item.address.startsWith(`${ip}:`));
  pairForm.connectAddress = match?.address || "";
}

function randomHex(bytes = 16) {
  const data = crypto.getRandomValues(new Uint8Array(bytes));
  return [...data].map((value) => value.toString(16).padStart(2, "0")).join("");
}

async function renderAndroidQr() {
  const module = await import("qrcode");
  const qr = module.default || module;
  androidQrImage.value = await qr.toDataURL(androidQrPayload.value, {
    errorCorrectionLevel: "M",
    margin: 1,
    width: 416,
    color: { dark: "#000000", light: "#ffffff" },
  });
}

function stopAndroidQr() {
  androidQrEpoch += 1;
  if (androidQrTimer) clearTimeout(androidQrTimer);
  androidQrTimer = null;
  androidQrState.value = "idle";
  androidQrPayload.value = "";
  androidQrImage.value = "";
  androidQrName.value = "";
  androidQrSecret.value = "";
  androidQrAddress.value = "";
}

async function startAndroidQr() {
  stopAndroidQr();
  const epoch = ++androidQrEpoch;
  androidQrName.value = `studio-${randomHex(16)}`;
  androidQrSecret.value = randomHex(16);
  androidQrPayload.value = `WIFI:T:ADB;S:${androidQrName.value};P:${androidQrSecret.value};;`;
  androidQrState.value = "waiting";
  androidQrMessage.value = "等待手机扫码";
  try {
    await renderAndroidQr();
  } catch (reason) {
    androidQrState.value = "failed";
    androidQrMessage.value = `二维码生成失败：${reason?.message || reason}`;
    return;
  }
  const deadline = Date.now() + 120_000;
  androidQrTimer = setTimeout(() => pollAndroidQr(epoch, deadline), 800);
}

async function pollAndroidQr(epoch, deadline) {
  if (epoch !== androidQrEpoch || !pairingOpen.value || androidPairMode.value !== "qr") return;
  if (Date.now() >= deadline) {
    androidQrState.value = "failed";
    androidQrMessage.value = "二维码已过期。请重新生成二维码，或切换到配对码连接。";
    return;
  }
  if (previewMode.value) {
    androidQrTimer = setTimeout(() => pollAndroidQr(epoch, deadline), 1000);
    return;
  }
  try {
    const result = normalizeResult(
      await invoke("phone_mirror_android_mdns_cmd"),
      "读取 Android 无线配对服务失败",
    );
    if (epoch !== androidQrEpoch || !pairingOpen.value) return;
    const service = (result.services || []).find(
      (item) => item.kind === "pairing" && item.name.replace(/\.$/, "") === androidQrName.value,
    );
    if (service) {
      androidQrState.value = "pairing";
      androidQrMessage.value = "已识别手机，正在配对…";
      androidQrAddress.value = service.address;
      const paired = normalizeResult(
        await invoke("phone_mirror_pair_cmd", {
          platform: "android",
          address: service.address,
          code: androidQrSecret.value,
          connectAddress: null,
        }),
        "无线配对失败",
      );
      androidQrState.value = paired.connected ? "connected" : paired.paired ? "paired" : "failed";
      androidQrMessage.value = paired.message || (paired.connected ? "手机已连接" : "配对完成，继续连接");
      // 代际复查(二轮深检中-2): pair 在途期间配对框可能被关闭/重开, 旧轮询不得写新代际状态
      if (epoch !== androidQrEpoch || !pairingOpen.value) return;
      if (paired.connected) await scan();
      return;
    }
    androidQrTimer = setTimeout(() => pollAndroidQr(epoch, deadline), 1200);
  } catch (reason) {
    if (epoch !== androidQrEpoch || !pairingOpen.value) return;
    androidQrState.value = "failed";
    androidQrMessage.value = reason?.message || String(reason);
  }
}

async function reconnectAndroidQr() {
  if (!androidQrAddress.value || busy.value) return;
  busy.value = "pair";
  try {
    const paired = normalizeResult(
      await invoke("phone_mirror_pair_cmd", {
        platform: "android",
        address: androidQrAddress.value,
        code: androidQrSecret.value,
        connectAddress: null,
      }),
      "连接已配对手机失败",
    );
    androidQrState.value = paired.connected ? "connected" : "paired";
    androidQrMessage.value = paired.message || (paired.connected ? "手机已连接" : "已配对，等待连接");
    if (paired.connected) await scan();
  } catch (reason) {
    androidQrState.value = "failed";
    androidQrMessage.value = reason?.message || String(reason);
  } finally {
    busy.value = "";
  }
}

function closePairing() {
  pairingOpen.value = false;
  androidHelpOpen.value = false;
  stopAndroidQr();
}

function switchAndroidPairMode(mode) {
  if (busy.value === "pair" || mode === androidPairMode.value) return;
  androidPairMode.value = mode;
  if (mode === "qr") void startAndroidQr();
  else stopAndroidQr();
}

async function submitPairing() {
  if (busy.value) return;
  if (!/^\d{6}$/.test(pairForm.code)) {
    error.value = "请输入手机显示的 6 位配对码";
    return;
  }
  busy.value = "pair";
  error.value = "";
  try {
    if (previewMode.value) {
      await new Promise((resolve) => setTimeout(resolve, 600));
      closePairing();
      toast("预览模式：已完成无线配对");
      return;
    }
    const result = normalizeResult(
      await invoke("phone_mirror_pair_cmd", {
        platform: "android",
        address: pairForm.address,
        code: pairForm.code,
        connectAddress: pairForm.connectAddress || null,
      }),
      "无线配对失败",
    );
    toast(result.message || (result.connected ? "无线设备已连接" : "配对完成"), result.connected ? "success" : "info");
    pairForm.code = "";
    if (result.connected) {
      closePairing();
      await scan();
    }
  } catch (reason) {
    error.value = reason?.message || String(reason);
  } finally {
    busy.value = "";
  }
}

async function disconnectHarmony(address) {
  if (busy.value) return;
  busy.value = "harmony-disconnect";
  harmonyMessage.value = "";
  try {
    if (!previewMode.value) {
      normalizeResult(
        await invoke("phone_mirror_disconnect_cmd", {
          platform: "harmony",
          address,
        }),
        "断开鸿蒙无线连接失败",
      );
      await scan();
    }
    harmonyMessage.value = "已断开并忘记该连接";
    harmonyFailed.value = false;
  } catch (reason) {
    harmonyMessage.value = reason?.message || String(reason);
    harmonyFailed.value = true;
  } finally {
    busy.value = "";
  }
}

// 鸿蒙连接入口(2026-12-24): 缺 HDC 组件时先弹下载确认框, 装完自动打开连接对话框
async function openHarmonyConnect() {
  await ensureFeatureComponents("harmony-connect", () => {
    harmonyOpen.value = true; harmonyAddress.value = ""; harmonyMessage.value = ""; harmonyFailed.value = false;
  });
}

async function submitHarmonyConnect() {
  if (busy.value) return;
  const address = harmonyAddress.value.trim();
  if (!/^(\[[0-9a-fA-F:]+\]|[^\s:]+):\d{2,5}$/.test(address)) {
    error.value = "请输入鸿蒙设备的 IP:端口";
    return;
  }
  busy.value = "harmony-connect";
  error.value = "";
  harmonyMessage.value = "正在连接…";
  harmonyFailed.value = false;
  try {
    if (previewMode.value) {
      await new Promise((resolve) => setTimeout(resolve, 500));
      harmonyMessage.value = "手机已连接";
      harmonyFailed.value = false;
      toast("预览模式：鸿蒙无线连接成功");
      return;
    }
    normalizeResult(
      await invoke("phone_mirror_connect_cmd", {
        platform: "harmony",
        address,
      }),
      "鸿蒙无线连接失败",
    );
    harmonyMessage.value = "手机已连接";
    harmonyFailed.value = false;
    await scan();
    toast("鸿蒙无线设备已连接", "success");
  } catch (reason) {
    harmonyMessage.value = reason?.message || String(reason);
    harmonyFailed.value = true;
  } finally {
    busy.value = "";
  }
}

async function loadDiagnostics(platformHint = "") {
  if (typeof platformHint !== "string") platformHint = "";
  diagPlatformHint.value = platformHint;
  diagnosticsOpen.value = true;
  diagnostics.value = null;
  if (previewMode.value) {
    diagnostics.value = {
      ok: true,
      available: true,
      providers: [{
        platform: "android",
        adbPath: "Android SDK Platform-Tools",
        managedPort: 0,
        scrcpy: { version: "4.0", bundled: true },
      }, {
        platform: "ios",
        capture: { protocol: "AVFoundation/CoreMediaIO", transport: "usb" },
      }, {
        platform: "harmony",
        hdcPort: 8710,
        java: "Java 运行环境",
        capture: { mode: "hosScrcpy", bridge: "VideoToolbox" },
      }],
      session: session.value,
    };
    return;
  }
  try {
    diagnostics.value = normalizeResult(
      await invoke("phone_mirror_diagnostics_cmd", {
        sessionId: session.value?.sessionId || null,
      }),
      "读取诊断失败",
    );
  } catch (reason) {
    diagnostics.value = { ok: false, error: reason?.message || String(reason) };
  }
}

function statusFromEvent(payload) {
  if (disposed) return;   // 卸载后迟到的状态事件不写已卸载组件的 refs(遍3中1)
  if (!payload?.sessionId) return;
  const hasControl = payload.control && typeof payload.control === "object";
  if (payload.sessionId !== session.value?.sessionId) {
    // 后台会话: 池内快照跟随更新; 失败的会话自动关闭并移出池(不影响当前预览)
    const entry = sessionPool.get(payload.sessionId);
    if (entry) {
      if (payload.state === "failed") {
        disposeEntry(entry);
        return;
      }
      if (hasControl) entry.session = { ...entry.session, control: payload.control };
      if ("airplayPin" in payload) entry.pin = payload.airplayPin || "";
      entry.receiving = payload.state === "streaming";
      entry.status = payload;
    } else if (activeEntry && !activeEntry.id) {
      // 启动响应前可能先收到状态；只重放本次启动最终确认的 ID。
      const events = activeEntry.pendingControlEvents;
      const previous = events.get(payload.sessionId);
      if (previous?.state !== "failed") {
        events.set(payload.sessionId, { ...previous, ...payload, control: payload.control || previous?.control });
      }
    }
    return;
  }
  if (payload.state === "failed" && payload.sessionId === stoppingSessionId) return;
  runtimeStatus.value = payload;
  if (hasControl) {
    session.value = { ...session.value, control: payload.control };
  }
  if (Object.prototype.hasOwnProperty.call(payload, "airplayPin")) {
    airplayPin.value = payload.airplayPin || "";
  }
  if (activeDevice.value?.transport === "airplay") {
    airplayReceiving.value = payload.state === "streaming";
    if (payload.state === "starting" || payload.state === "capturing") airplayReceiving.value = false;
  }
  if (payload.state === "failed") {
    failEntry(activeEntry, translateEngineMessage(payload.error) || "手机投屏采集已失败");
  }
}

function disposeSessions() {
  disposeEntry(activeEntry);
  for (const entry of sessionPool.values()) disposeEntry(entry);
}

function handlePageHide() {
  disposeSessions();
}

function handleWindowBlur() {
  releaseInput();
}

function currentDialog() {
  return Array.from(mirrorPage.value?.querySelectorAll(".pm-overlay [role='dialog']") || []).at(-1);
}

function handleKeydown(event) {
  if (event.key === "Tab" && hasOpenDialog.value) {
    const dialog = currentDialog();
    if (!dialog) return;
    const controls = Array.from(dialog.querySelectorAll(
      "button:not(:disabled), input:not(:disabled), a[href], summary",
    )).filter((element) => element.getClientRects().length);
    const first = controls[0];
    const last = controls.at(-1);
    const focused = document.activeElement;
    if (!controls.includes(focused) || (event.shiftKey ? focused === first : focused === last)) {
      event.preventDefault();
      const target = event.shiftKey ? last : first;
      (target || dialog).focus();
    }
    return;
  }
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "r") {
    event.preventDefault();
    if (!loading.value && !busy.value) void scan();
    return;
  }
  if (event.key !== "Escape") return;
  if (componentGate.value) {
    if (!componentGateBusy.value) componentGate.value = null;
    event.preventDefault();
    return;
  }
  if (phoneTextOpen.value) closePhoneText();
  else if (airplayOpen.value) airplayOpen.value = false;
  else if (guideOpen.value) guideOpen.value = false;
  else if (pairingOpen.value) closePairing();
  else if (harmonyOpen.value) harmonyOpen.value = false;
  else if (diagnosticsOpen.value) diagnosticsOpen.value = false;
  else return;
  event.preventDefault();
}

watch(openDialogs, async (opened, previous) => {
  if (opened.some(Boolean)) {
    if (!previous.some(Boolean)) dialogTrigger = document.activeElement;
    const dialog = await nextTick(currentDialog);
    if (dialog && !dialog.contains(document.activeElement)) dialog.focus();
  } else {
    const trigger = dialogTrigger;
    dialogTrigger = null;
    await nextTick();
    if (!disposed && !hasOpenDialog.value && trigger?.isConnected) trigger.focus();
  }
});

watch(() => props.previewMirror, () => {
  if (previewMode.value) void scan();
});

onMounted(async () => {
  window.addEventListener("pagehide", handlePageHide);
  window.addEventListener("blur", handleWindowBlur);
  window.addEventListener("keydown", handleKeydown);
  document.addEventListener("pointerdown", handleDocumentPointerDown);
  document.addEventListener("fullscreenchange", handleFullscreenChange);
  telemetryTimer = setInterval(() => { void reportTelemetryTick(); }, 1000);
  if (isTauri) {
    void (async () => {
      try {
        const { getCurrentWindow } = await import("@tauri-apps/api/window");
        const win = getCurrentWindow();
        // disposed 守卫(遍3中1): await 期间组件卸载时立即反注册, 防窗口级监听泄漏
        unlistenFsResize = await win.listen("tauri://resize", async () => {
          try { appFullscreen.value = await win.isFullscreen(); } catch (e) { /* 忽略 */ }
        }).then((un) => { if (disposed) un(); else unlistenFsResize = un; });
      } catch (e) { /* 非 Tauri 窗口环境忽略 */ }
    })();
  }
  let listenerError = "";
  if (isTauri) {
    try {
      {
        const un = await listen("phone-mirror://status", (event) => statusFromEvent(event.payload));
        if (disposed) { un(); } else { unlistenStatus = un; }
      }
    } catch (reason) {
      listenerError = reason?.message || String(reason);
    }
  }
  await scan();
  if (listenerError && !error.value) {
    error.value = `无法监听投屏状态：${listenerError}`;
  }
  if (previewMode.value && new URLSearchParams(location.search).get("scene") === "pair") {
    openPairing();
  }
});

onUnmounted(() => {
  // 输入响应超时定时器随组件卸载统一清除(12-27 深检 L9)
  for (const timer of pendingInputTimers) clearTimeout(timer);
  pendingInputTimers.clear();
  disposed = true;
  stopStartTimer();
  stopTelemetryTimer();
  // 录屏收尾定时器链(2s finalize)同样随卸载清除: 避免卸载后 toast/保存弹窗
  // 在已销毁视图上继续触发(2027-01-01 深检 P2; 录屏文件本身的收尾走 beforeunload)
  clearRecordingTimers();
  window.removeEventListener("pagehide", handlePageHide);
  window.removeEventListener("blur", handleWindowBlur);
  window.removeEventListener("keydown", handleKeydown);
  document.removeEventListener("pointerdown", handleDocumentPointerDown);
  document.removeEventListener("fullscreenchange", handleFullscreenChange);
  document.removeEventListener("pointerlockchange", handlePointerLockChange);
  unlistenFsResize?.();
  unlistenStatus?.();
  stopAndroidQr();
  disposeSessions();
});
</script>

<template>
  <section ref="mirrorPage" class="phone-mirror-page" aria-labelledby="phone-mirror-title">
    <div class="pm-page" :inert="hasOpenDialog || undefined" :class="{ 'pm-preview-mode': showMirrorPreview, 'pm-app-fullscreen': appFullscreen }">
      <header class="pm-page-head">
        <div class="pm-page-heading">
          <div>
            <h1 id="phone-mirror-title">手机投屏</h1>
            <p>插上数据线，或直接开启无线接收。手机连接后即可查看画面。</p>
          </div>
        </div>
      </header>

      <div v-if="error" class="pm-banner danger" role="alert">
        <span><svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6.7"/><path d="M8 4.6v4.2M8 11.4h.01"/></svg>{{ error }}</span>
        <button type="button" @click="error = ''">关闭</button>
      </div>
      <div v-else-if="!loading && !toolAvailable" class="pm-banner warning">
        <span><svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6.7"/><path d="M8 4.6v4.2M8 11.4h.01"/></svg>{{ toolError }}</span>
        <button type="button" @click="loadDiagnostics()">查看诊断</button>
      </div>


      <div v-if="captureDraft.pending" class="pm-banner warning pm-pending-recording">
        <span role="status">
          {{ captureDraft.saving ? "正在保存录屏…" : `录屏待保存（${formatBytes(captureDraft.pending.blob.size)}）` }}
          {{ captureDraft.message }} 刷新或退出会丢失未保存的录屏。
        </span>
        <div>
          <button type="button" :disabled="captureDraft.saving" @click="savePendingRecording">
            {{ captureDraft.message ? "重试保存" : "保存录屏" }}
          </button>
          <button type="button" :disabled="captureDraft.saving" @click="discardPendingRecording">丢弃录屏</button>
        </div>
      </div>

      <template v-if="!showMirrorPreview">
        <section v-if="devices.length" class="pm-discovered">
          <div class="pm-section-head">
            <div class="pm-section-title">
              <h2>已发现的手机</h2>
              <span>{{ devices.length }}</span>
            </div>
            <button class="pm-refresh" type="button" :disabled="loading || !!busy" @click="scan">
              <svg viewBox="0 0 16 16" aria-hidden="true" :class="{ spinning: loading }"><path d="M12.9 5.2A5.5 5.5 0 1 0 13.5 9"/><path d="M13.5 2.8v3.4h-3.4"/></svg>
              <span>{{ loading ? "正在检测" : "重新检测" }}</span>
            </button>
          </div>
          <div class="pm-discovered-card">
            <div v-for="(device, index) in devices" :key="deviceKey(device)" class="pm-discovered-row" :class="{ active: deviceKey(device) === selectedDeviceKey }">
              <span class="pm-discovered-icon" :class="device.platform">
                <svg v-if="device.platform === 'android'" viewBox="0 0 24 24" class="pm-brand-logo" aria-hidden="true"><g fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M5.6 3.9 7 6.7M18.4 3.9 17 6.7"/></g><path fill="currentColor" fill-rule="evenodd" d="M4.2 10.7a7.8 7.3 0 0 1 15.6 0Zm4.6-3.2a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0Zm4.4 0a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0Z"/><rect x="6.2" y="12" width="11.6" height="9.2" rx="1.8" fill="currentColor"/><rect x="2.6" y="12.2" width="2.3" height="6.8" rx="1.15" fill="currentColor"/><rect x="19.1" y="12.2" width="2.3" height="6.8" rx="1.15" fill="currentColor"/><rect x="8.6" y="21.2" width="2.3" height="2.6" rx="1.15" fill="currentColor"/><rect x="13.1" y="21.2" width="2.3" height="2.6" rx="1.15" fill="currentColor"/></svg>
                <svg v-else-if="device.platform === 'harmony'" viewBox="0 0 24 24" class="pm-brand-logo" fill="currentColor" aria-hidden="true"><path d="M1.861 0H3.59v3.548h3.861V0H9.19v8.883H7.458V5.136H3.59v3.746H1.858Zm8.248 8.883ZM13.854 0h1.706l2.809 4.7h.1L21.278 0h1.719v8.883h-1.719v-4.38l.1-1.489h-.1l-2.334 3.983h-1.039l-2.347-3.983h-.1l.1 1.489v4.38h-1.706Zm4.702 21.648a4.082 4.082 0 0 1-1.154-.161 3.417 3.417 0 0 1-1.01-.484 3.5 3.5 0 0 1-.8-.782 3.817 3.817 0 0 1-.538-1.092l1.666-.62a2.411 2.411 0 0 0 .643 1.116 1.683 1.683 0 0 0 1.207.434 2.173 2.173 0 0 0 .524-.062 1.749 1.749 0 0 0 .459-.2 1.02 1.02 0 0 0 .328-.335.88.88 0 0 0 .118-.459 1.052 1.052 0 0 0-.092-.447 1.031 1.031 0 0 0-.315-.373 2.538 2.538 0 0 0-.564-.335 8.135 8.135 0 0 0-.852-.335l-.577-.2a4.753 4.753 0 0 1-.774-.335 3.44 3.44 0 0 1-.7-.509 2.662 2.662 0 0 1-.525-.695 2.093 2.093 0 0 1-.2-.918 2.248 2.248 0 0 1 .21-.968 2.433 2.433 0 0 1 .616-.794 2.87 2.87 0 0 1 .957-.533 3.726 3.726 0 0 1 1.246-.2 3.57 3.57 0 0 1 1.22.186 2.783 2.783 0 0 1 .879.459 2.468 2.468 0 0 1 .59.608 2.9 2.9 0 0 1 .328.633l-1.56.62a1.55 1.55 0 0 0-.485-.67 1.387 1.387 0 0 0-.944-.3 1.655 1.655 0 0 0-.957.261.754.754 0 0 0-.38.658.843.843 0 0 0 .367.682 4.232 4.232 0 0 0 1.167.534l.59.186a6.271 6.271 0 0 1 1.023.434 2.948 2.948 0 0 1 .8.57 2.191 2.191 0 0 1 .511.769 2.44 2.44 0 0 1 .183.98 2.317 2.317 0 0 1-.3 1.2 2.559 2.559 0 0 1-.747.819 3.361 3.361 0 0 1-1.036.484 4.184 4.184 0 0 1-1.128.161Zm-13.028 0a4.441 4.441 0 0 1-3.23-1.34 4.757 4.757 0 0 1-.956-1.476 4.912 4.912 0 0 1-.339-1.824 4.813 4.813 0 0 1 .339-1.811 4.569 4.569 0 0 1 .956-1.477 4.38 4.38 0 0 1 1.427-.992 4.5 4.5 0 0 1 1.8-.36 4.417 4.417 0 0 1 1.79.36 4.343 4.343 0 0 1 1.44.992 4.418 4.418 0 0 1 .944 1.477 4.67 4.67 0 0 1 .351 1.811 4.765 4.765 0 0 1-.351 1.824 4.589 4.589 0 0 1-.944 1.476 4.495 4.495 0 0 1-3.23 1.34Zm0-1.588a2.822 2.822 0 0 0 1.125-.223 2.761 2.761 0 0 0 .92-.621 2.723 2.723 0 0 0 .617-.955 3.321 3.321 0 0 0 .23-1.253 3.227 3.227 0 0 0-.23-1.24 2.7 2.7 0 0 0-.617-.968 2.759 2.759 0 0 0-.92-.62 2.821 2.821 0 0 0-1.125-.223 2.856 2.856 0 0 0-2.057.844 2.946 2.946 0 0 0-.617.968 3.388 3.388 0 0 0-.218 1.24 3.488 3.488 0 0 0 .218 1.253 2.972 2.972 0 0 0 .617.955 2.856 2.856 0 0 0 2.057.843Zm4.972 1.389Zm-8.269 1.039h6.5V24h-6.5Z"/></svg>
                <svg v-else viewBox="0 0 24 24" class="pm-brand-logo" fill="currentColor" aria-hidden="true"><path d="M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04-2.04.027-3.91 1.183-4.961 3.014-2.117 3.675-.546 9.103 1.519 12.09 1.013 1.454 2.208 3.09 3.792 3.03 1.52-.065 2.09-.987 3.935-.987 1.831 0 2.35.987 3.96.948 1.637-.026 2.676-1.48 3.676-2.948 1.232-1.778 1.698-3.5 1.724-3.586-.038-.013-3.25-1.241-3.284-4.914-.026-3.078 2.514-4.552 2.63-4.632-.037-.012-1.443-1.602-3.738-1.66-2.51-.05-4.35 1.42-5.192 2.86zm3.55-5.522c.898-1.094 1.506-2.612 1.34-4.128-1.294.052-2.86.86-3.786 1.946-.83.965-1.558 2.5-1.364 3.972 1.44.112 2.912-.728 3.81-1.79z"/></svg>
              </span>
              <span class="pm-discovered-copy">
                <b>{{ device.name }}</b>
                <small>{{ deviceMetaLabel(device) }}</small>
              </span>
              <span class="pm-status-pill" :class="device.status">{{ device.status === "ready" ? "就绪" : device.status === "unauthorized" ? "待授权" : "已断开" }}</span>
              <button class="pm-method-secondary pm-view-device" type="button" :disabled="device.status !== 'ready' || !!busy" @click="openDevicePreview(device)">查看画面</button>
              <span v-if="index < devices.length - 1" class="pm-row-divider" aria-hidden="true"></span>
            </div>
          </div>
        </section>

        <div class="pm-section-head">
          <h2>{{ devices.length ? "连接另一台手机" : "连接方式" }}</h2>
          <button v-if="!devices.length" class="pm-refresh" type="button" :disabled="loading || !!busy" @click="scan">
            <svg viewBox="0 0 16 16" aria-hidden="true" :class="{ spinning: loading }"><path d="M12.9 5.2A5.5 5.5 0 1 0 13.5 9"/><path d="M13.5 2.8v3.4h-3.4"/></svg>
            <span>{{ loading ? "正在检测" : "重新检测" }}</span>
          </button>
        </div>
        <div class="pm-method-grid">
          <article class="pm-method pm-method-card">
            <div class="pm-method-head">
              <span class="pm-method-icon blue cable" aria-hidden="true">
                <svg viewBox="0 0 24 24">
                  <rect class="pm-cable-cap" x="9.4" y="2.6" width="5.2" height="3.4" rx="1.05" />
                  <rect class="pm-cable-neck" x="10" y="5.8" width="4" height="2.2" rx=".65" />
                  <rect class="pm-cable-body" x="7.2" y="7.5" width="9.6" height="10.5" rx="1.45" />
                  <path class="pm-cable-slot" d="M12 9.9v5.5" />
                  <rect class="pm-cable-stem" x="11.1" y="18" width="1.8" height="4.2" rx=".9" />
                </svg>
              </span>
              <div><b>用数据线连接</b><small>iPhone · Android · 鸿蒙</small></div>
            </div>
            <p>插线并在手机上授权，设备会自动出现。需支持数据传输。</p>
            <div class="pm-method-actions">
              <button class="pm-method-secondary" type="button" @click="openGuide">
                <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 2.5h7.2A1.8 1.8 0 0 1 12 4.3v9.2H4.6A1.6 1.6 0 0 1 3 11.9V2.5Z"/><path d="M4.6 11.8H12M5.4 5h4.2"/></svg>
                连接指南
              </button>
            </div>
          </article>

          <article v-if="airplayCardShown" class="pm-method pm-method-card">
            <div class="pm-method-head">
              <span class="pm-method-icon">
                <svg viewBox="0 0 24 24" class="pm-brand-logo" fill="currentColor" aria-hidden="true"><path d="M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04-2.04.027-3.91 1.183-4.961 3.014-2.117 3.675-.546 9.103 1.519 12.09 1.013 1.454 2.208 3.09 3.792 3.03 1.52-.065 2.09-.987 3.935-.987 1.831 0 2.35.987 3.96.948 1.637-.026 2.676-1.48 3.676-2.948 1.232-1.778 1.698-3.5 1.724-3.586-.038-.013-3.25-1.241-3.284-4.914-.026-3.078 2.514-4.552 2.63-4.632-.037-.012-1.443-1.602-3.738-1.66-2.51-.05-4.35 1.42-5.192 2.86zm3.55-5.522c.898-1.094 1.506-2.612 1.34-4.128-1.294.052-2.86.86-3.786 1.946-.83.965-1.558 2.5-1.364 3.972 1.44.112 2.912-.728 3.81-1.79z"/></svg>
              </span>
              <div><b>iPhone 无线投屏</b><small>AirPlay · 无需安装 App</small></div>
            </div>
            <p>手机与 Mac 连接同一无线网络，通过屏幕镜像连接。</p>
            <div class="pm-method-actions">
              <button class="pm-method-primary" type="button" :disabled="airplayStarting" @click="startAirplayReceiver">
                {{ !providerAvailable('airplay') ? "正在检测…" : airplayStarting ? "正在开启…" : airplayReceiving ? "查看画面" : airplayError ? "重试无线接收" : "开启无线接收" }}
              </button>
              <button v-if="providerAvailable('airplay')" class="pm-inline-link" type="button" @click="openAirplay('guide')">指南与帮助</button>
            </div>
          </article>

          <article class="pm-method pm-method-card">
            <div class="pm-method-head">
              <span class="pm-method-icon">
                <svg viewBox="0 0 24 24" class="pm-brand-logo" aria-hidden="true"><g fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M5.6 3.9 7 6.7M18.4 3.9 17 6.7"/></g><path fill="currentColor" fill-rule="evenodd" d="M4.2 10.7a7.8 7.3 0 0 1 15.6 0Zm4.6-3.2a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0Zm4.4 0a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0Z"/><rect x="6.2" y="12" width="11.6" height="9.2" rx="1.8" fill="currentColor"/><rect x="2.6" y="12.2" width="2.3" height="6.8" rx="1.15" fill="currentColor"/><rect x="19.1" y="12.2" width="2.3" height="6.8" rx="1.15" fill="currentColor"/><rect x="8.6" y="21.2" width="2.3" height="2.6" rx="1.15" fill="currentColor"/><rect x="13.1" y="21.2" width="2.3" height="2.6" rx="1.15" fill="currentColor"/></svg>
              </span>
              <div><b>Android 无线配对</b><small>Android 11 及以上</small></div>
            </div>
            <p>开启手机无线调试，扫码或输入配对码连接。</p>
            <div class="pm-method-actions">
              <button class="pm-method-secondary" type="button" @click="openPairing()">
                <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2.3" y="2.3" width="4.2" height="4.2" rx=".6"/><rect x="9.5" y="2.3" width="4.2" height="4.2" rx=".6"/><rect x="2.3" y="9.5" width="4.2" height="4.2" rx=".6"/><path d="M9.5 9.5h1.7v1.7H9.5zM12 12h1.7v1.7H12zM12 9.5h1.7M9.5 13.7h1.7"/></svg>
                设置无线配对
              </button>
            </div>
          </article>

          <article class="pm-method pm-method-card">
            <div class="pm-method-head">
              <span class="pm-method-icon blue">
                <span class="pm-platform-mark harmony" aria-hidden="true"></span>
              </span>
              <div><b>鸿蒙无线调试</b><small>手机与 Mac 在同一局域网</small></div>
            </div>
            <p>使用手机无线调试页面显示的 IP 地址和端口连接。</p>
            <div class="pm-method-actions">
              <button class="pm-method-secondary" type="button" :disabled="busy === 'harmony-connect'" @click="openHarmonyConnect">
                <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2.5 6.1a7.4 7.4 0 0 1 11 0M4.6 8.4a4.5 4.5 0 0 1 6.8 0M6.7 10.7a1.9 1.9 0 0 1 2.6 0"/><circle cx="8" cy="12.8" r=".65" fill="currentColor" stroke="none"/></svg>
                连接鸿蒙无线
              </button>
            </div>
          </article>
        </div>
        <div class="pm-page-foot">
          <svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6.5"/><path d="M8 7.1v4M8 4.9h.01"/></svg>
          <span>设备状态会自动更新</span>
          <i>·</i>
          <button class="pm-inline-link" type="button" @click="loadDiagnostics()">
            连接遇到问题？
            <svg viewBox="0 0 10 10" aria-hidden="true"><path d="m3.2 1.8 3.3 3.2-3.3 3.2"/></svg>
          </button>
        </div>
      </template>

      <div v-else class="pm-workbench" :class="{ 'airplay-active': sessionDevice?.transport === 'airplay' }">
        <aside v-if="sessionDevice?.transport !== 'airplay'" class="pm-devices" aria-label="已连接设备">
          <header>
            <b>已连接设备</b>
            <span>{{ devices.length }} 台</span>
          </header>
          <button
            v-for="device in devices"
            :key="deviceKey(device)"
            class="pm-device"
            :class="{ active: deviceKey(device) === selectedDeviceKey }"
            type="button"
            @click="selectDevice(device)"
          >
            <span class="pm-device-icon">
              <svg v-if="device.platform === 'ios'" viewBox="0 0 24 24" class="pm-brand-logo" fill="currentColor" aria-hidden="true"><path d="M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04-2.04.027-3.91 1.183-4.961 3.014-2.117 3.675-.546 9.103 1.519 12.09 1.013 1.454 2.208 3.09 3.792 3.03 1.52-.065 2.09-.987 3.935-.987 1.831 0 2.35.987 3.96.948 1.637-.026 2.676-1.48 3.676-2.948 1.232-1.778 1.698-3.5 1.724-3.586-.038-.013-3.25-1.241-3.284-4.914-.026-3.078 2.514-4.552 2.63-4.632-.037-.012-1.443-1.602-3.738-1.66-2.51-.05-4.35 1.42-5.192 2.86zm3.55-5.522c.898-1.094 1.506-2.612 1.34-4.128-1.294.052-2.86.86-3.786 1.946-.83.965-1.558 2.5-1.364 3.972 1.44.112 2.912-.728 3.81-1.79z"/></svg>
              <svg v-else-if="device.platform === 'harmony'" viewBox="0 0 24 24" class="pm-brand-logo" fill="currentColor" aria-hidden="true"><path d="M1.861 0H3.59v3.548h3.861V0H9.19v8.883H7.458V5.136H3.59v3.746H1.858Zm8.248 8.883ZM13.854 0h1.706l2.809 4.7h.1L21.278 0h1.719v8.883h-1.719v-4.38l.1-1.489h-.1l-2.334 3.983h-1.039l-2.347-3.983h-.1l.1 1.489v4.38h-1.706Zm4.702 21.648a4.082 4.082 0 0 1-1.154-.161 3.417 3.417 0 0 1-1.01-.484 3.5 3.5 0 0 1-.8-.782 3.817 3.817 0 0 1-.538-1.092l1.666-.62a2.411 2.411 0 0 0 .643 1.116 1.683 1.683 0 0 0 1.207.434 2.173 2.173 0 0 0 .524-.062 1.749 1.749 0 0 0 .459-.2 1.02 1.02 0 0 0 .328-.335.88.88 0 0 0 .118-.459 1.052 1.052 0 0 0-.092-.447 1.031 1.031 0 0 0-.315-.373 2.538 2.538 0 0 0-.564-.335 8.135 8.135 0 0 0-.852-.335l-.577-.2a4.753 4.753 0 0 1-.774-.335 3.44 3.44 0 0 1-.7-.509 2.662 2.662 0 0 1-.525-.695 2.093 2.093 0 0 1-.2-.918 2.248 2.248 0 0 1 .21-.968 2.433 2.433 0 0 1 .616-.794 2.87 2.87 0 0 1 .957-.533 3.726 3.726 0 0 1 1.246-.2 3.57 3.57 0 0 1 1.22.186 2.783 2.783 0 0 1 .879.459 2.468 2.468 0 0 1 .59.608 2.9 2.9 0 0 1 .328.633l-1.56.62a1.55 1.55 0 0 0-.485-.67 1.387 1.387 0 0 0-.944-.3 1.655 1.655 0 0 0-.957.261.754.754 0 0 0-.38.658.843.843 0 0 0 .367.682 4.232 4.232 0 0 0 1.167.534l.59.186a6.271 6.271 0 0 1 1.023.434 2.948 2.948 0 0 1 .8.57 2.191 2.191 0 0 1 .511.769 2.44 2.44 0 0 1 .183.98 2.317 2.317 0 0 1-.3 1.2 2.559 2.559 0 0 1-.747.819 3.361 3.361 0 0 1-1.036.484 4.184 4.184 0 0 1-1.128.161Zm-13.028 0a4.441 4.441 0 0 1-3.23-1.34 4.757 4.757 0 0 1-.956-1.476 4.912 4.912 0 0 1-.339-1.824 4.813 4.813 0 0 1 .339-1.811 4.569 4.569 0 0 1 .956-1.477 4.38 4.38 0 0 1 1.427-.992 4.5 4.5 0 0 1 1.8-.36 4.417 4.417 0 0 1 1.79.36 4.343 4.343 0 0 1 1.44.992 4.418 4.418 0 0 1 .944 1.477 4.67 4.67 0 0 1 .351 1.811 4.765 4.765 0 0 1-.351 1.824 4.589 4.589 0 0 1-.944 1.476 4.495 4.495 0 0 1-3.23 1.34Zm0-1.588a2.822 2.822 0 0 0 1.125-.223 2.761 2.761 0 0 0 .92-.621 2.723 2.723 0 0 0 .617-.955 3.321 3.321 0 0 0 .23-1.253 3.227 3.227 0 0 0-.23-1.24 2.7 2.7 0 0 0-.617-.968 2.759 2.759 0 0 0-.92-.62 2.821 2.821 0 0 0-1.125-.223 2.856 2.856 0 0 0-2.057.844 2.946 2.946 0 0 0-.617.968 3.388 3.388 0 0 0-.218 1.24 3.488 3.488 0 0 0 .218 1.253 2.972 2.972 0 0 0 .617.955 2.856 2.856 0 0 0 2.057.843Zm4.972 1.389Zm-8.269 1.039h6.5V24h-6.5Z"/></svg>
              <svg v-else viewBox="0 0 24 24" class="pm-brand-logo" aria-hidden="true"><g fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M5.6 3.9 7 6.7M18.4 3.9 17 6.7"/></g><path fill="currentColor" fill-rule="evenodd" d="M4.2 10.7a7.8 7.3 0 0 1 15.6 0Zm4.6-3.2a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0Zm4.4 0a1.2 1.2 0 1 0 2.4 0 1.2 1.2 0 1 0-2.4 0Z"/><rect x="6.2" y="12" width="11.6" height="9.2" rx="1.8" fill="currentColor"/><rect x="2.6" y="12.2" width="2.3" height="6.8" rx="1.15" fill="currentColor"/><rect x="19.1" y="12.2" width="2.3" height="6.8" rx="1.15" fill="currentColor"/><rect x="8.6" y="21.2" width="2.3" height="2.6" rx="1.15" fill="currentColor"/><rect x="13.1" y="21.2" width="2.3" height="2.6" rx="1.15" fill="currentColor"/></svg>
            </span>
            <span class="pm-device-copy">
              <b>{{ device.name }}</b>
              <small>
                <i class="pm-dot" :class="device.status === 'ready' ? 'green' : 'amber'"></i>
                <span class="pm-device-meta" :title="deviceCardMetaLabel(device)">{{ deviceCardMetaLabel(device) }}</span>
              </small>
            </span>
          </button>
          <div class="pm-device-note">连接另一台手机后，会出现在这里。切换设备会先停止当前会话。</div>
        </aside>

        <section class="pm-preview" aria-label="手机画面预览">
          <header class="pm-preview-head">
            <div class="pm-preview-identity">
              <button class="pm-back" type="button" title="返回连接方式" aria-label="返回连接方式" :disabled="!!busy" @click="backToConnections">
                <svg viewBox="0 0 16 16" aria-hidden="true"><path d="m10.2 3-4.7 5 4.7 5"/></svg>
                <span>返回</span>
              </button>
              <div>
                <b>{{ activeDevice?.name || "手机" }}</b>
                <small :title="`${deviceMetaLabel(activeDevice)} · ${statusText}`">{{ deviceMetaLabel(activeDevice) }} · {{ statusText }}</small>
              </div>
            </div>
            <div class="pm-preview-actions">
              <button class="pm-icon-btn" type="button" title="更换背景" aria-label="更换背景" @click="cycleFullscreenBg">
                <svg viewBox="0 0 18 18" aria-hidden="true"><rect x="2.5" y="3.5" width="13" height="11" rx="2"/><circle cx="6.3" cy="7.2" r="1.4"/><path d="m4.6 12.6 2.9-2.9 2.3 2.3 2.4-2.8 3.2 3.2"/></svg>
              </button>
              <div class="pm-quality" aria-label="画质模式">
                <button v-for="option in [{ value: 'speed', label: '流畅' }, { value: 'balanced', label: '高清' }, { value: 'sharp', label: '原画' }]"
                        :key="option.value" type="button" :class="{ active: quality === option.value }"
                        :disabled="!!busy" @click="changeQuality(option.value)">{{ option.label }}</button>
              </div>
              <button class="pm-icon-btn" type="button" title="截图" aria-label="保存当前画面" :disabled="!streaming" @click="screenshot">
                <svg viewBox="0 0 18 18" aria-hidden="true"><rect x="2.5" y="5" width="13" height="10" rx="2"/><path d="M6 5.2 7.2 3.5h3.6L12 5.2M9 8.1a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z"/></svg>
              </button>
              <button class="pm-icon-btn" type="button" :title="fullscreenActive ? '退出全屏' : '全屏预览'" :aria-label="fullscreenActive ? '退出全屏' : '全屏预览'" :disabled="!streaming" @click="toggleFullscreen">
                <svg viewBox="0 0 18 18" aria-hidden="true"><path d="M6.5 2.5h-4v4M11.5 2.5h4v4M15.5 11.5v4h-4M6.5 15.5h-4v-4"/></svg>
              </button>
              <button class="pm-rec-btn" :class="{ recording }" type="button"
                      :title="recording ? '停止并保存录屏' : captureDraft.pending ? '请先保存或丢弃待保存的录屏' : recordingSupported ? '开始录屏' : '当前画面不支持录屏'"
                      :aria-label="recording ? '停止并保存录屏' : '开始录屏'"
                      :aria-pressed="recording"
                      :disabled="recordingStopping || (!recording && (!recordingSupported || captureDraft.pending || captureDraft.active))" @click="toggleRecording">
                <svg viewBox="0 0 18 18" aria-hidden="true">
                  <circle v-if="!recording" class="pm-rec-dot" cx="9" cy="9" r="5.5"/>
                  <rect v-else class="pm-rec-stop" x="5" y="5" width="8" height="8" rx="1.6"/>
                </svg>
              </button>
              <div ref="phoneTextAnchor" class="pm-keyboard-anchor">
                <button class="pm-icon-btn" type="button" title="向手机输入文字" aria-label="向手机输入文字"
                        :disabled="!streaming || !controlCapabilities.text" @click="focusPhoneKeyboard">
                  <svg viewBox="0 0 18 18" aria-hidden="true"><rect x="2" y="4.5" width="14" height="9" rx="1.7"/><path d="M5 7.5h.01M7.6 7.5h.01M10.2 7.5h.01M12.8 7.5h.01M5.2 11h7.6"/></svg>
                </button>
                <form v-if="phoneTextOpen" class="pm-text-popover" @submit.prevent="submitPhoneText">
                  <label for="pm-phone-text">输入文字</label>
                  <textarea id="pm-phone-text" ref="phoneTextInput" v-model="phoneTextValue" rows="3"
                            maxlength="4096" autocomplete="off" spellcheck="false"
                            @compositionstart="composing = true"
                            @compositionend="composing = false"
                            @keydown.enter.exact="phoneTextEnter"></textarea>
                  <div class="pm-text-popover-actions">
                    <button class="pm-method-secondary" type="button" @click="closePhoneText">取消</button>
                    <button class="pm-method-primary" type="submit" :disabled="!phoneTextValue">发送</button>
                  </div>
                </form>
              </div>
              <button class="pm-btn danger" type="button" :disabled="!session || !!busy" @click="stopMirror()">停止</button>
            </div>
          </header>

          <div ref="stage" class="pm-stage" :class="{ 'has-video': streaming, 'is-app-fullscreen': fullscreenActive }" :style="stageStyle">
            <video v-if="session" ref="video" autoplay muted playsinline draggable="false"
                   :class="{ 'pm-video-waiting': !streaming, 'pm-video-interactive': controlSupported && relativePointer }"
                   @pointerdown="pointerDown" @pointermove="pointerMove" @pointerup="pointerUp"
                   @pointercancel="pointerCancel" @lostpointercapture="pointerLost"
                   @pointerenter="videoCursorEnter" @pointerleave="videoCursorLeave"
                   @mousedown="videoCursorEnter"
                   @contextmenu.prevent @dragstart.prevent @wheel="wheel"></video>
            <span v-for="r in ripples" :key="r.id" class="pm-ripple"
                  :style="{ left: r.x + 'px', top: r.y + 'px' }" aria-hidden="true"></span>
            <div v-if="pointerLocked" class="pm-lock-hint">已锁定鼠标到手机 · 按 ESC 退出</div>
            <div v-if="fullscreenActive" class="pm-fs-tools">
              <button class="pm-icon-btn" type="button" title="更换背景" aria-label="更换背景" @click="cycleFullscreenBg">
                <svg viewBox="0 0 18 18" aria-hidden="true"><rect x="2.5" y="3.5" width="13" height="11" rx="2"/><circle cx="6.3" cy="7.2" r="1.4"/><path d="m4.6 12.6 2.9-2.9 2.3 2.3 2.4-2.8 3.2 3.2"/></svg>
              </button>
              <button class="pm-fs-tool" type="button" @click="exitFullscreen">退出全屏</button>
            </div>
            <textarea ref="keyboardCapture" class="pm-keyboard-capture" aria-label="手机键盘输入"
                      tabindex="-1" autocomplete="off" autocorrect="off" autocapitalize="off" spellcheck="false"
                      @keydown="keyboardKey($event, true)" @keyup="keyboardKey($event, false)"
                      @compositionstart="composing = true"
                      @compositionend="composing = false; commitKeyboardInput($event)"
                      @input="commitKeyboardInput" @paste="pasteIntoPhone"></textarea>
            <div v-if="!streaming" class="pm-stage-empty">
              <div class="pm-empty-art" aria-hidden="true">
                <span class="pm-empty-phone"></span><span class="pm-empty-arrow">→</span><span class="pm-empty-screen"></span>
              </div>
              <template v-if="activeDevice?.status === 'unauthorized'">
                <h2>等待手机授权</h2>
                <p>请在手机上允许这台电脑进行 USB 调试，然后重新检测。</p>
                <button class="pm-btn" type="button" @click="scan">重新检测</button>
              </template>
              <template v-else-if="activeDevice?.status !== 'ready'">
                <h2>手机当前不可用</h2>
                <p>{{ activeDevice?.detail || "请重新连接手机并保持解锁。" }}</p>
                <button class="pm-btn" type="button" @click="scan">重新检测</button>
              </template>
              <template v-else-if="startingMirror">
                <h2>{{ activeDevice?.platform === "harmony" ? "正在启动鸿蒙投屏" : activeDevice?.platform === "airplay" ? "正在开启无线接收" : "正在准备手机画面" }}</h2>
                <p>{{ startProgressText }}</p>
                <span class="pm-spinner" aria-label="正在连接"></span>
              </template>
              <template v-else-if="state === 'capturing'">
                <template v-if="activeDevice?.transport === 'airplay'">
                  <h2>等待 iPhone 连接</h2>
                  <p>在 iPhone 控制中心打开“屏幕镜像”，选择“{{ activeDevice?.name || "CC Flash" }}”。</p>
                  <div v-if="airplayPin" class="pm-airplay-pin"><span>验证码</span><b>{{ airplayPin }}</b></div>
                </template>
                <template v-else>
                  <h2>设备已连接，正在等待首帧</h2>
                  <p>如果手机处于锁屏，请先解锁；安全页面可能不允许采集。</p>
                </template>
                <span class="pm-spinner" aria-label="等待首帧"></span>
              </template>
              <template v-else-if="state === 'failed'">
                <h2>投屏已中断</h2>
                <p>{{ error || runtimeStatus?.error || "请重新检测设备后再次开始。" }}</p>
                <button class="pm-btn" type="button" :disabled="!!busy || loading" @click="retryInterruptedMirror">
                  {{ activeDevice?.transport === "airplay" ? "重新开启接收" : activeDevice?.platform === "harmony" ? "重新投屏" : "重新检测" }}
                </button>
              </template>
              <template v-else>
                <h2>已就绪，开始投屏</h2>
                <p>实时查看并操作手机；点击、拖动、滚轮和键盘只会在你操作画面时发送到手机。</p>
                <button class="pm-btn primary pm-start" type="button" :disabled="!canStart" @click="startMirror()">
                  {{ busy === "start" ? "正在连接…" : "开始投屏" }}
                </button>
              </template>
            </div>
          </div>

          <footer class="pm-preview-foot">
            <span><i class="pm-dot" :class="streaming ? 'green' : state === 'failed' ? 'red' : 'amber'"></i>{{ streaming ? (controlSupported ? "实时画面 · 可直接操控" : "实时画面 · 仅观看") : statusText }}</span>
            <span v-if="recording" class="pm-recording-status"><i class="pm-dot red"></i>录屏中 {{ recordingClock() }} · {{ formatBytes(recordingSize) }}</span>
            <span v-if="streaming && adaptiveBadge" class="pm-adaptive" :class="'is-' + adaptiveBadge.tone" :title="adaptiveTitle">{{ adaptiveBadge.label }}</span>
            <span v-if="shownWidth && shownHeight" :title="linkTitle || null">{{ shownWidth }} × {{ shownHeight }}<template v-if="shownFps"> · {{ shownFps }} FPS</template><template v-if="shownBitrate > 0"> · {{ formatBitrate(shownBitrate) }}</template><template v-if="shownFrameInterval > 0"> · {{ Math.round(shownFrameInterval) }} ms</template><template v-if="firstFrame"> · 首帧 {{ (firstFrame / 1000).toFixed(1) }}s</template><template v-if="linkInline"> · {{ linkInline }}</template></span>
            <span v-else-if="controlSupported">点击、拖动、滚轮和键盘均可操作手机</span>
          </footer>
        </section>
      </div>
    </div>

    <div v-if="pairingOpen" class="pm-overlay" @click.self="closePairing">
      <section class="pm-dialog pm-arc-dialog pm-android-dialog" role="dialog" tabindex="-1" aria-modal="true" aria-labelledby="pm-pair-title">
        <header class="pm-arc-dialog-head">
          <div>
            <h2 id="pm-pair-title">连接 Android 无线调试</h2>
          </div>
          <button class="pm-dialog-close" type="button" aria-label="关闭无线配对" @click="closePairing">×</button>
        </header>
        <div class="pm-arc-dialog-body">
          <div class="pm-segmented pm-android-tabs" role="tablist" aria-label="配对方式">
            <button type="button" :class="{ active: androidPairMode === 'qr' }" @click="switchAndroidPairMode('qr')">扫码配对</button>
            <button type="button" :class="{ active: androidPairMode === 'code' }" @click="switchAndroidPairMode('code')">配对码</button>
          </div>
          <div class="pm-android-subhead">
            <span>Android 11 及以上 · 手机与 Mac 连接同一局域网</span>
            <div class="pm-help-anchor">
              <button class="pm-help-pill" type="button" @click="androidHelpOpen = !androidHelpOpen">ⓘ 开启指引</button>
              <div v-if="androidHelpOpen" class="pm-help-popover">
                <div class="pm-help-popover-head"><b>开启无线调试</b><button type="button" aria-label="关闭开启指引" @click="androidHelpOpen = false">×</button></div>
                <p>在手机设置中搜索「开发者选项」，开启「无线调试」。若未开启开发者选项，可在「关于手机」中连续点击版本号 7 次。</p>
                <p>请允许 CC Flash 访问本地网络。公司或访客 Wi-Fi 可能隔离局域网设备；无法发现时可切换至配对码手动填写地址。</p>
              </div>
            </div>
          </div>

          <template v-if="androidPairMode === 'qr'">
            <div v-if="androidQrState === 'waiting'" class="pm-qr-layout">
              <div class="pm-qr-code">
                <img v-if="androidQrImage" :src="androidQrImage" alt="Android 无线调试配对二维码">
                <span v-else class="pm-spinner dark"></span>
              </div>
              <div class="pm-qr-copy">
                <h3>用手机扫描二维码</h3>
                <div><span>1</span><p>打开开发者选项中的“无线调试”</p></div>
                <div><span>2</span><p>轻点“使用二维码配对设备”，扫描此二维码</p></div>
                <div><span>3</span><p>扫码后约 2 分钟内完成；若始终无响应，部分网络会过滤 mDNS 组播，请改用「配对码」标签手动填写</p></div>
              </div>
            </div>
            <div v-else class="pm-qr-state">
              <span class="pm-spinner dark" v-if="androidQrState === 'pairing'"></span>
              <strong>{{ androidQrState === "connected" ? "手机已连接" : androidQrState === "paired" ? "配对完成，继续连接" : androidQrState === "failed" ? "配对未完成" : "正在与手机配对" }}</strong>
              <p>{{ androidQrState === "connected" ? "可从设备列表打开手机投屏。" : androidQrState === "failed" ? "查看下方原因后重试，也可切换到配对码。" : "请保持手机的无线调试开启。" }}</p>
            </div>
            <div class="pm-qr-status">
              <span>{{ androidQrState === "waiting" ? "等待手机扫码" : androidQrMessage }}</span>
              <button v-if="androidQrState !== 'pairing'" class="pm-inline-link" type="button" @click="startAndroidQr">
                {{ androidQrState === "connected" ? "连接另一台" : androidQrState === "waiting" ? "刷新二维码" : "重新生成二维码" }}
              </button>
            </div>
          </template>

          <template v-else>
            <p class="pm-dialog-paragraph">在手机“无线调试”中选择“使用配对码配对设备”，保持弹窗打开。</p>
            <div class="pm-pair-service-head">
              <b>附近等待配对的手机</b>
              <button class="pm-inline-link" type="button" :disabled="busy === 'pair'" @click="scan">刷新</button>
            </div>
            <button v-for="service in pairingServices" :key="service.address" class="pm-pair-service" type="button" @click="selectPairing(service)">
              <span>{{ pairForm.address === service.address ? "●" : "○" }}</span>
              <div><b>{{ service.name }}</b><small>{{ service.address }}</small></div>
            </button>
            <p v-if="!pairingServices.length" class="pm-dialog-paragraph">打开手机上的配对码弹窗后，点击刷新查找，也可直接填写配对地址。</p>
            <div class="pm-fields">
              <label v-if="!pairingServices.length"><span>配对地址（IP:端口）</span><input v-model.trim="pairForm.address" placeholder="例如 192.168.1.20:37001" autocomplete="off"></label>
              <label><span>6 位配对码</span><input v-model.trim="pairForm.code" inputmode="numeric" maxlength="6" placeholder="输入手机上显示的配对码" autocomplete="one-time-code"></label>
              <label><span>连接地址（可选）</span><input v-model.trim="pairForm.connectAddress" placeholder="留空以自动连接" autocomplete="off"></label>
            </div>
          </template>
        </div>
        <footer class="pm-arc-dialog-foot">
          <span class="pm-foot-note">{{ androidPairMode === "qr" ? (androidQrState === "paired" ? "无需重新扫码" : androidQrState === "connected" ? "设备已就绪" : "扫码后自动配对并连接") : "有线连接无需无线配对" }}</span>
          <button class="pm-method-secondary" type="button" @click="closePairing">关闭</button>
          <button v-if="androidPairMode === 'qr' && androidQrState === 'paired'" class="pm-method-primary" type="button" @click="reconnectAndroidQr">重新连接</button>
          <button v-if="androidPairMode === 'code'" class="pm-method-primary" type="button" :disabled="busy === 'pair'" @click="submitPairing">{{ busy === "pair" ? "正在连接…" : "配对并连接" }}</button>
        </footer>
      </section>
    </div>

    <div v-if="guideOpen" class="pm-overlay" @click.self="guideOpen = false">
      <section class="pm-dialog pm-arc-dialog pm-cable-dialog" role="dialog" tabindex="-1" aria-modal="true" aria-labelledby="pm-guide-title">
        <header class="pm-arc-dialog-head pm-cable-head">
          <div><h2 id="pm-guide-title">数据线连接指南</h2><p>选择手机系统，按顺序完成连接与授权。</p></div>
          <button class="pm-dialog-close" type="button" aria-label="关闭连接指南" @click="guideOpen = false">×</button>
        </header>
        <div class="pm-arc-dialog-body pm-cable-body">
          <div class="pm-segmented pm-cable-tabs" role="tablist" aria-label="手机系统">
            <button v-for="item in [{ key: 'iphone', label: 'iPhone' }, { key: 'android', label: 'Android' }, { key: 'harmony', label: '鸿蒙' }]"
                    :key="item.key" type="button" role="tab" :aria-selected="guidePlatform === item.key"
                    :class="{ active: guidePlatform === item.key }" @click="guidePlatform = item.key">{{ item.label }}</button>
          </div>
          <div class="pm-guide-steps pm-cable-steps">
            <template v-if="guidePlatform === 'iphone'">
              <div><b>01</b><span><strong>连接 iPhone 与 Mac</strong><p>使用支持数据传输的数据线，保持 iPhone 亮屏并解锁。</p></span></div>
              <div><b>02</b><span><strong>信任这台电脑</strong><p>在 iPhone 上轻点“信任此电脑”，按提示输入锁屏密码。</p></span></div>
              <div><b>03</b><span><strong>查看手机画面</strong><p>首次使用请先在下方允许读取手机画面（不会开启电脑摄像头）。就绪后点击“查看画面”，在浏览器中开始投屏。</p></span></div>
            </template>
            <template v-else-if="guidePlatform === 'harmony'">
              <div><b>01</b><span><strong>开启开发者模式</strong><p>在手机设置中搜索“软件版本”，连续点按版本号 7 次，并按手机提示完成确认或重启。</p></span></div>
              <div><b>02</b><span><strong>开启 USB 调试</strong><p>在“设置 → 系统 → 开发者选项”中开启“USB 调试”。</p></span></div>
              <div><b>03</b><span><strong>连接并信任这台电脑</strong><p>使用支持数据传输的数据线连接 Mac，解锁手机并允许调试；如有“始终信任”选项，可保留后续连接授权。</p></span></div>
              <div><b>04</b><span><strong>查看手机画面</strong><p>设备就绪后，从列表打开投屏。CC Flash 会自动准备所需组件；手机无需另装应用。</p></span></div>
            </template>
            <template v-else>
              <div><b>01</b><span><strong>开启开发者选项</strong><p>在“设置 → 关于手机”的版本信息中，连续点按“版本号”7 次。不同品牌的路径可能不同。</p></span></div>
              <div><b>02</b><span><strong>开启 USB 调试</strong><p>返回设置，搜索“开发者选项”，开启其中的“USB 调试”。</p></span></div>
              <div><b>03</b><span><strong>插线并允许调试</strong><p>用支持数据传输的数据线连接 Mac，解锁手机并允许这台电脑进行 USB 调试。</p></span></div>
              <div><b>04</b><span><strong>查看手机画面</strong><p>设备就绪后，点击“查看画面”，在浏览器中开始投屏。</p></span></div>
            </template>
          </div>
          <details class="pm-disclosure">
            <summary>没有发现手机？</summary>
            <p>{{ guidePlatform === "iphone" ? "确认数据线支持数据传输，尝试重新插拔或更换 USB 接口。保持 iPhone 解锁，并检查“信任此电脑”提示。" : guidePlatform === "harmony" ? "确认数据线支持数据传输，尝试重新插拔或更换 USB 接口，并检查手机上的 USB 调试授权与“仅充电模式下允许 ADB/HDC 调试”设置。" : "确认数据线支持数据传输，尝试重新插拔或更换 USB 接口，并检查手机上的 USB 调试授权。有线连接无需无线配对。" }}</p>
          </details>
        </div>
        <footer class="pm-arc-dialog-foot">
          <span>授权完成后，设备列表会自动更新。</span>
          <button class="pm-method-secondary" type="button" @click="guideOpen = false">完成</button>
        </footer>
      </section>
    </div>

    <div v-if="airplayOpen" class="pm-overlay" @click.self="airplayOpen = false">
      <section class="pm-dialog pm-arc-dialog pm-airplay-dialog" role="dialog" tabindex="-1" aria-modal="true" aria-labelledby="pm-airplay-title">
        <header class="pm-arc-dialog-head">
          <div><h2 id="pm-airplay-title">iPhone 无线投屏</h2><p>通过 AirPlay 屏幕镜像连接，无需数据线。</p></div>
          <button class="pm-dialog-close" type="button" aria-label="关闭弹窗" @click="airplayOpen = false">×</button>
        </header>
        <div class="pm-arc-dialog-body pm-airplay-body">
          <div class="pm-airplay-setup">
            <div class="pm-airplay-setup-head">
              <span class="pm-method-icon blue">
                <svg class="pm-iphone-airplay-icon" viewBox="0 0 20 20" aria-hidden="true"><rect x="4.2" y="1.7" width="11.6" height="16.6" rx="3"/><path d="M8.1 3.4h3.8"/><rect x="6.5" y="6.1" width="7" height="5.3" rx=".8"/><path d="m8.1 14.6 1.9-2.4 1.9 2.4Z" fill="currentColor" stroke="none"/></svg>
              </span>
              <div><b>iPhone 无线接收</b><small>控制中心 → 屏幕镜像</small></div>
            </div>
            <p>手机和 Mac 连接同一 Wi-Fi。开启接收后，在 iPhone 的“控制中心 → 屏幕镜像”中选择这台 Mac。</p>
            <button class="pm-method-primary" type="button" :disabled="airplayStarting" @click="startAirplayReceiver">
              {{ !providerAvailable('airplay') ? "组件不可用" : airplayStarting ? "正在开启…" : airplayError ? "重试无线接收" : airplayReceiving ? "查看画面" : "开启无线接收" }}
            </button>
            <div v-if="airplayError" class="pm-inline-notice">
              <span>⚠</span><p>{{ airplayError }}</p>
              <button class="pm-inline-link" type="button" @click="openAirplayDiagnostics">查看诊断</button>
            </div>
          </div>
          <div class="pm-guide-section">
            <h3>▣ 在 iPhone 上连接</h3>
            <div class="pm-guide-section-step"><b>1</b><p>让 iPhone 与 Mac 连接同一 Wi-Fi，然后开启上方的无线接收。</p></div>
            <div class="pm-guide-section-step"><b>2</b><p>打开 iPhone 控制中心，轻点“屏幕镜像”，选择“{{ airplayReceiverName || "这台 Mac" }}”。</p></div>
            <div class="pm-guide-section-step"><b>3</b><p>如果手机要求验证码，输入 Connect 显示的数字。连接后点击“查看画面”。</p></div>
          </div>
        </div>
        <footer class="pm-arc-dialog-foot">
          <span>关闭窗口后，已开启的接收会继续保持。</span>
          <button class="pm-method-secondary" type="button" @click="airplayOpen = false">完成</button>
        </footer>
      </section>
    </div>

    <!-- 功能触发组件确认框: 只列该功能缺的组, 勾选下载完成后自动续做原操作 -->
    <div v-if="componentGate" class="pm-overlay" @click.self="componentGateBusy ? null : (componentGate = null)">
      <section class="pm-dialog pm-gate-dialog" role="dialog" aria-modal="true" aria-labelledby="pm-gate-title">
        <header class="pm-gate-head">
          <h2 id="pm-gate-title">需要下载组件</h2>
          <p>依赖组件未下载的功能不可用；下载一次，之后离线可用。</p>
          <button class="pm-dialog-close" type="button" aria-label="关闭" :disabled="componentGateBusy" @click="componentGate = null">×</button>
        </header>
        <div class="pm-gate-body">
          <label v-for="group in componentGate.missing" :key="group.id" class="pm-gate-row" :class="{ unsupported: group.supported === false }">
            <input v-if="componentGate.missing.length > 1 && group.supported !== false" type="checkbox" v-model="componentGate.checked[group.id]" />
            <span class="pm-gate-name">
              {{ group.label }}
              <span v-if="group.supported === false" class="pm-component-tag">当前平台不可用</span>
            </span>
            <span class="pm-gate-size">{{ group.supported === false ? "—" : formatBytes(group.totalBytes) }}</span>
          </label>
          <p v-if="componentGate.missing.length > 1" class="pm-gate-hint">只下载勾选项；完成后自动继续刚才的操作。</p>
          <div v-if="componentGateBusy" class="pm-gate-bar" role="progressbar" :aria-valuenow="gateProgressPct" aria-valuemin="0" aria-valuemax="100">
            <i :style="{ width: gateProgressPct + '%' }"></i>
            <span>{{ gateProgressLabel }} {{ gateProgressPct }}%</span>
          </div>
        </div>
        <footer class="pm-gate-foot">
          <span v-if="componentGate.missing.length > 1" class="pm-gate-sum">已选 {{ componentGate.missing.filter(group => componentGate.checked[group.id]).length }}/{{ componentGate.missing.length }} 项 · {{ formatBytes(gateDownloadSize) }}</span>
          <button class="pm-gate-cancel" type="button" :disabled="componentGateBusy" @click="componentGate = null">取消</button>
          <button class="pm-method-primary" type="button" :disabled="componentGateBusy || !componentGate.missing.some(group => group.supported !== false && (componentGate.missing.length === 1 || componentGate.checked[group.id]))" @click="confirmComponentGate">
            {{ componentGateBusy ? `下载中 ${gateProgressPct}%` : "下载并继续" }}
          </button>
        </footer>
      </section>
    </div>

    <div v-if="harmonyOpen" class="pm-overlay" @click.self="harmonyOpen = false">
      <section class="pm-dialog pm-arc-dialog pm-harmony-dialog" role="dialog" tabindex="-1" aria-modal="true" aria-labelledby="pm-harmony-title">
        <header class="pm-arc-dialog-head">
          <div><h2 id="pm-harmony-title">连接鸿蒙无线调试</h2><p>手机与 Mac 连接同一 Wi-Fi，在手机“开发者选项”中打开“无线调试”。</p></div>
          <button class="pm-dialog-close" type="button" aria-label="关闭鸿蒙无线连接" @click="harmonyOpen = false">×</button>
        </header>
        <div class="pm-arc-dialog-body pm-harmony-body">
          <label class="pm-labeled-field">
            <span>手机上的 IP 地址和端口</span>
            <input v-model.trim="harmonyAddress" :disabled="busy === 'harmony-connect'" placeholder="例如 192.168.1.20:12345" autocomplete="off" @keydown.enter.prevent="submitHarmonyConnect">
            <small>连接时请在手机上允许调试。地址变化后，在这里更新即可。</small>
          </label>
          <div v-if="harmonyMessage" class="pm-harmony-status" :class="{ failed: harmonyFailed }">
            <span>{{ harmonyFailed ? "⚠" : "✓" }}</span>
            <p>{{ harmonyMessage }}</p>
          </div>
          <div v-if="savedHarmonyConnections.length" class="pm-saved-connections">
            <b>已保存的连接</b>
            <div v-for="address in savedHarmonyConnections" :key="address">
              <span>⌁</span>
              <code>{{ address }}</code>
              <button type="button" :disabled="!!busy" @click="disconnectHarmony(address)">断开并忘记</button>
            </div>
          </div>
          <p class="pm-dialog-paragraph">授权后的连接会自动恢复。USB 和无线使用同一设备记录；远程共享沿用你已有的设置。</p>
        </div>
        <footer class="pm-arc-dialog-foot">
          <button class="pm-method-secondary" type="button" @click="harmonyOpen = false">关闭</button>
          <button class="pm-method-primary" type="button" :disabled="busy === 'harmony-connect' || !harmonyAddress.trim()" @click="submitHarmonyConnect">{{ busy === "harmony-connect" ? "连接中…" : "连接" }}</button>
        </footer>
      </section>
    </div>

    <div v-if="diagnosticsOpen" class="pm-overlay" @click.self="diagnosticsOpen = false">
      <section class="pm-dialog pm-diagnostics" role="dialog" tabindex="-1" aria-modal="true" aria-labelledby="pm-diag-title">
        <header>
          <div><h2 id="pm-diag-title">手机投屏诊断</h2><p>仅显示工具、会话和脱敏状态，不包含画面、SDP 或配对码。</p></div>
          <button class="pm-dialog-close" type="button" aria-label="关闭诊断" @click="diagnosticsOpen = false">×</button>
        </header>
        <div v-if="!diagnostics" class="pm-diag-loading"><span class="pm-spinner"></span>正在读取诊断…</div>
        <template v-else>
          <div class="pm-diag-row"><span>平台</span><b>{{ diagPlatform ? { android: "Android", ios: "iPhone", harmony: "鸿蒙", airplay: "iPhone 无线（AirPlay）" }[diagPlatform] || diagPlatform : "未连接" }}</b></div>
          <div class="pm-diag-row"><span>电脑操控</span><b>{{ controlSupported ? "可用" : controlDetail }}</b></div>
          <div class="pm-diag-row"><span>电脑录屏</span><b>{{ recordingSupported ? "可用" : streaming ? "当前系统不支持" : "开始投屏后可用" }}</b></div>
          <template v-if="diagPlatform === 'android'">
            <div class="pm-diag-row"><span>ADB</span><b>{{ providerDiagnostics.adbPath || inventory.adbPath || "未检测到" }}</b></div>
            <div class="pm-diag-row"><span>ADB 服务端口</span><b>{{ providerDiagnostics.managedPort || 5037 }}</b></div>
            <div class="pm-diag-row"><span>scrcpy</span><b>{{ providerDiagnostics.scrcpy?.version || "4.0" }}{{ providerDiagnostics.scrcpy?.bundled ? " · 随应用提供" : "" }}</b></div>
          </template>
          <template v-else-if="diagPlatform === 'ios'">
            <div class="pm-diag-row"><span>采集协议</span><b>{{ providerDiagnostics.capture?.protocol || "AVFoundation/CoreMediaIO" }}</b></div>
            <div class="pm-diag-row"><span>传输</span><b>USB 有线</b></div>
          </template>
          <template v-else-if="diagPlatform === 'harmony'">
            <div class="pm-diag-row"><span>HDC</span><b>{{ providerDiagnostics.hdc || "已随系统发现" }}</b></div>
            <div class="pm-diag-row"><span>HDC 端口</span><b>{{ providerDiagnostics.hdcPort || 8710 }}</b></div>
            <div class="pm-diag-row"><span>Java</span><b>{{ providerDiagnostics.java || "已检测" }}</b></div>
            <div class="pm-diag-row"><span>采集链路</span><b>{{ providerDiagnostics.capture?.mode || "hosScrcpy" }} · {{ providerDiagnostics.capture?.bridge || "VideoToolbox" }}</b></div>
          </template>
          <template v-else-if="diagPlatform === 'airplay'">
            <div class="pm-diag-row"><span>接收器</span><b>{{ providerDiagnostics.receiver || "UxPlay 1.73.6" }}</b></div>
            <div class="pm-diag-row"><span>传输</span><b>AirPlay 无线 · Bonjour</b></div>
            <div class="pm-diag-row"><span>视频桥</span><b>{{ providerDiagnostics.video || "H.264 + VideoToolbox" }}</b></div>
          </template>
          <template v-for="id in diagComponentIds" :key="id">
            <div v-if="id !== 'engine'" class="pm-diag-row">
              <span>{{ (diagnostics.components || []).find(item => item.id === id)?.label || id }}</span>
              <b>{{ componentState(id) }}{{ id === "adb" && diagnostics.adbComponentPath ? " · " + diagnostics.adbComponentPath : "" }}{{ id === "hdc" && diagnostics.hdcComponentPath ? " · " + diagnostics.hdcComponentPath : "" }}</b>
            </div>
          </template>
          <div class="pm-diag-row"><span>引擎</span><b>{{ engineDiagText }}</b></div>
          <div class="pm-diag-row"><span>设备</span><b>{{ activeDevice?.name || "无" }}</b></div>
          <div class="pm-diag-row"><span>会话</span><b>{{ session?.sessionId || "无活动会话" }}</b></div>
          <div class="pm-diag-row"><span>状态</span><b>{{ diagnostics.session?.state || statusText }}</b></div>
          <div v-if="diagnostics.session?.error" class="pm-banner danger">{{ diagnostics.session.error }}</div>
          <div v-if="diagnostics.error" class="pm-banner danger">{{ diagnostics.error }}</div>
        </template>
        <footer><button class="pm-btn primary" type="button" @click="diagnosticsOpen = false">关闭</button></footer>
      </section>
    </div>
  </section>
</template>
