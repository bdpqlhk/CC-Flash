import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("./style/12-phone-mirror.css", import.meta.url), "utf8");
const remote = readFileSync(new URL("./modules/RemoteWorkspace.vue", import.meta.url), "utf8");
const mirror = readFileSync(new URL("./modules/PhoneMirror.vue", import.meta.url), "utf8");

function declaration(selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = css.match(new RegExp(`(?:^|\\n)${escaped}\\s*\\{([\\s\\S]*?)\\n\\}`));
  assert.ok(match, `missing selector ${selector}`);
  return match[0];
}

test("phone mirror page colors are driven by the global skin tokens", () => {
  const page = declaration(".phone-mirror-page");
  for (const token of [
    "--pm-ink: var(--text)",
    "--pm-secondary: var(--text2)",
    "--pm-line: var(--card-border)",
    "--pm-surface: var(--card)",
    "--pm-accent: var(--accent)",
    "--pm-accent-bg: var(--accent-bg)",
    "--pm-success: var(--success)",
    "--pm-danger: var(--danger)",
    "--pm-warning: var(--warning)",
  ]) {
    assert.ok(page.includes(token), `skin alias missing: ${token}`);
  }
  assert.match(declaration(".main.mirror-main"), /background:\s*var\(--bg\)/);
  assert.doesNotMatch(css, /color-scheme:\s*light/);
});

test("phone mirror page-level surfaces never fall back to a fixed light color", () => {
  for (const [selector, property] of [
    [".pm-method-card", "background"],
    [".pm-preview", "background"],
    [".pm-dialog", "background"],
    [".pm-arc-dialog", "background"],
    [".pm-help-popover", "background"],
    [".pm-airplay-setup", "background"],
    [".pm-saved-connections > div", "background"],
  ]) {
    assert.match(
      declaration(selector),
      new RegExp(`${property}:\\s*var\\(--pm-(?:surface|surface-inset)\\)`),
      `${selector} must use a skin surface token`,
    );
  }
  // 二维码白底是识别所需的功能性例外，必须显式保留。
  const qr = declaration(".pm-qr-code");
  assert.match(qr, /background:\s*#fff/i);
  assert.match(qr, /二维码必须保留白色静区/);
});

test("remote workspace aliases the same global skin tokens", () => {
  for (const token of [
    "--rw-bg: var(--bg)",
    "--rw-panel: var(--panel)",
    "--rw-text: var(--text)",
    "--rw-muted: var(--text2)",
    "--rw-faint: var(--text3)",
    "--rw-line: var(--card-border)",
    "--rw-blue: var(--accent)",
    "--rw-blue-bg: var(--accent-bg)",
  ]) {
    assert.ok(remote.includes(token), `remote skin alias missing: ${token}`);
  }
  assert.match(remote, /\[data-mode="light"\] \.remote-workspace\s*\{\s*color-scheme:\s*light;/);
});

test("remote workspace contains no hard-coded palette colors", () => {
  assert.doesNotMatch(remote, /#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(/);
});

test("phone mirror navigation and long metadata stay readable", () => {
  // 主页面(连接方式)无页面级返回; 仅二级页(投屏画面)保留"返回连接方式"
  assert.doesNotMatch(mirror, /pm-page-back/);
  assert.match(mirror, /class="pm-back"[\s\S]*?<span>返回<\/span>/);
  assert.match(mirror, /class="pm-device-meta"/);
  assert.match(css, /\.pm-device-meta\s*\{[^}]*overflow-wrap:\s*anywhere/);
  assert.match(declaration(".phone-mirror-page"), /display:\s*flex/);
  assert.match(declaration(".pm-page.pm-preview-mode"), /flex:\s*1 1 0/);
});

test("phone mirror device metadata follows the unified platform display rules", () => {
  const transport = mirror.match(/function transportLabel\(device\)\s*\{[\s\S]*?\n\}/)?.[0] || "";
  assert.match(transport, /transport === "usb"\) return "USB 有线"/);
  assert.match(transport, /transport === "adb-wireless"\) return "ADB 无线"/);
  assert.match(transport, /transport === "hdc-wireless"\) return "HDC 无线"/);
  assert.doesNotMatch(mirror, /platform === "harmony"\) return "HDC 无线"/);
  assert.match(mirror, /const model = device\?\.model\?\.trim\(\) \|\| ""/);
  assert.match(mirror, /\^iOS Device\$/i);
  assert.match(mirror, /function deviceCardMetaLabel\(device\)/);
  assert.match(mirror, /deviceCardMetaLabel\(device\)/);
});

test("phone mirror keeps control readiness and recording state consistent with session events", () => {
  assert.match(mirror, /const scannedName = device\.name\?\.trim\(\)/);
  assert.match(mirror, /name: scannedName \|\| sessionName \|\| "手机"/);
  assert.match(mirror, /pendingControlEvent/);
  assert.match(mirror, /payload\.control/);
  assert.match(mirror, /session\.value = \{ \.\.\.session\.value, control: payload\.control \}/);
  assert.match(mirror, /if \(recording\.value\) await stopRecording\(\)/);
  assert.match(mirror, /if \(activeDevice\.value\?\.platform === "ios" && event\.key === "Escape"\)/);
});

test("phone mirror toast clears the wrapped preview footer", () => {
  assert.match(declaration(".pm-preview-foot"), /flex-wrap:\s*wrap/);
  assert.match(declaration(".pm-preview-foot .pm-control-hint"), /flex:\s*1 1 100%/);
  assert.match(
    css,
    /body:has\(\.pm-page\) \.toast-container\s*\{[^}]*bottom:\s*calc\(104px \+ env\(safe-area-inset-bottom, 0px\)\)/,
  );
});

test("phone mirror retries critical input instead of dropping releases under backpressure", () => {
  assert.match(
    mirror,
    /message\.includes\("繁忙"\)[\s\S]*?inputQueue\.unshift\(event\)/,
  );
});

test("phone mirror reports decoder telemetry and renders adaptive quality status", () => {
  assert.match(mirror, /function collectPeerTelemetry\(connection\)/);
  assert.match(mirror, /connection\.getStats\(\)/);
  assert.match(mirror, /entry\?\.type !== "inbound-rtp"/);
  assert.match(mirror, /entry\.kind !== "video" && entry\.mediaType !== "video"/);
  assert.match(mirror, /report\.framesReceived/);
  assert.match(mirror, /report\.framesDecoded/);
  assert.match(mirror, /report\.framesDropped/);
  assert.match(mirror, /report\.bytesReceived/);
  assert.match(
    mirror,
    /invoke\("phone_mirror_telemetry_cmd",\s*\{[\s\S]*?sessionId,[\s\S]*?framesReceived:[\s\S]*?framesDecoded:[\s\S]*?framesDropped:[\s\S]*?bytesReceived:/,
  );
  // 只对当前激活的真实会话采样，预览/已卸载/非 streaming 状态不取 stats
  assert.match(mirror, /if \(disposed \|\| previewMode\.value \|\| telemetryInFlight\) return;/);
  assert.match(mirror, /if \(!connection \|\| !sessionId \|\| state\.value !== "streaming"\) return;/);
  assert.match(mirror, /if \(peer !== connection \|\| session\.value\?\.sessionId !== sessionId\) return;/);
  assert.match(mirror, /telemetryTimer = setInterval\(\(\) => \{ void reportTelemetryTick\(\); \}, 1000\)/);
  assert.match(mirror, /function stopTelemetryTimer\(\)[\s\S]*?clearInterval\(telemetryTimer\)/);
  assert.match(mirror, /onUnmounted\(\(\) => \{[\s\S]*?stopTelemetryTimer\(\);/);

  // 页脚实际码率/帧间隔与自适应徽标、tooltip 内容
  assert.match(mirror, /const shownBitrate = computed\(/);
  assert.match(mirror, /const shownFrameInterval = computed\(/);
  assert.match(mirror, /formatBitrate\(shownBitrate\)/);
  assert.match(mirror, /Math\.round\(shownFrameInterval\)/);
  assert.match(
    mirror,
    /<span v-if="streaming && adaptiveBadge" class="pm-adaptive" :class="'is-' \+ adaptiveBadge\.tone" :title="adaptiveTitle">\{\{ adaptiveBadge\.label \}\}<\/span>/,
  );
  for (const label of ["自适应 · 稳定", "已降档", "回升中", "切换中"]) {
    assert.ok(mirror.includes(`"${label}"`), `missing adaptive badge label: ${label}`);
  }
  // 固定画质设备不展示徽章(2026-12-23 用户决策: unsupported → null)
  assert.ok(!mirror.includes(`"固定画质"`), "固定画质 badge 应已移除");
  assert.match(mirror, /if \(adaptive\.switching\) return \{ tone: "switching", label: "切换中" \};/);
  assert.match(mirror, /当前档位：/);
  assert.match(mirror, /目标帧率：/);
  assert.match(mirror, /目标码率：/);
  assert.match(mirror, /原因：/);
  assert.match(mirror, /关键帧请求：\$\{adaptive\.keyframeRequests \?\? 0\} 次/);
  // 预览 fixture 必须补齐新字段，避免模板读取 undefined
  assert.match(mirror, /bitrateBps: 6_400_000,[\s\S]*?frameIntervalMs: 36,[\s\S]*?droppedFrames: 0,[\s\S]*?link: \{ rttMs: 0, lossPermille: 0, freezes: 0 \},[\s\S]*?adaptive: \{/);

  // 网络层信号(借鉴 DD-Remote 按延迟/卡顿降档): RTT 取选中 candidate-pair, 丢包/冻结取 inbound-rtp
  assert.match(mirror, /function pickPairRttMs\(pairs, transport\)/);
  assert.match(mirror, /entry\?\.type === "candidate-pair"/);
  assert.match(mirror, /transport\?\.selectedCandidatePairId/);
  assert.match(mirror, /pair\?\.currentRoundTripTime/);
  assert.match(mirror, /Math\.round\(rtt \* 1000\) : 0/);
  assert.match(mirror, /packetsLost: Math\.max\(0, Math\.round\(num\(report\.packetsLost\)\)\)/, "packetsLost 规范允许回落, 必须截 0");
  assert.match(mirror, /freezes: num\(report\.freezeCount\)/);
  assert.match(mirror, /freezeMs: Math\.round\(num\(report\.totalFreezesDuration\) \* 1000\)/);
  assert.match(
    mirror,
    /invoke\("phone_mirror_telemetry_cmd",\s*\{[\s\S]*?bytesReceived:[\s\S]*?packetsReceived:[\s\S]*?packetsLost:[\s\S]*?freezes:[\s\S]*?freezeMs:[\s\S]*?rttMs: report\.rttMs/,
  );
  // 链路指标展示: tooltip 全量(含 0 丢包), 页脚只挑非零项
  assert.match(mirror, /const linkInline = computed\(/);
  assert.match(mirror, /const linkTitle = computed\(/);
  assert.match(mirror, /`延迟 \$\{Math\.round\(rtt\)\} ms`/);
  assert.match(mirror, /链路：\$\{linkTitle\.value\}/);
  assert.match(mirror, /<template v-if="linkInline"> · \{\{ linkInline \}\}<\/template>/);
});

test("phone mirror adaptive badge uses skin status tokens only", () => {
  const blocks = [
    [".pm-preview-foot .pm-adaptive", "--pm-secondary"],
    [".pm-preview-foot .pm-adaptive.is-steady", "--pm-success"],
    [".pm-preview-foot .pm-adaptive.is-degraded", "--pm-warning"],
    [".pm-preview-foot .pm-adaptive.is-recovering", "--pm-accent"],
    [".pm-preview-foot .pm-adaptive.is-switching", "--pm-secondary"],
    [".pm-preview-foot .pm-adaptive.is-unsupported", "--pm-tertiary"],
  ];
  for (const [selector, token] of blocks) {
    const block = declaration(selector);
    assert.match(block, new RegExp(`color:\\s*var\\(${token}\\)`), `${selector} must use ${token}`);
    assert.doesNotMatch(block, /#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(/, `${selector} must not hard-code colors`);
  }
});
