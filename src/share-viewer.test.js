import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const viewer = readFileSync(new URL("../src-tauri/src/share/viewer.html", import.meta.url), "utf8");

test("share viewer follows host themes instead of a fixed light palette", () => {
  assert.doesNotMatch(viewer, /<meta name="color-scheme" content="light">/);
  for (const theme of ["signal", "default", "rose", "purple", "amber", "mint"]) {
    assert.match(viewer, new RegExp(`data-theme="${theme}"`));
  }
  assert.match(viewer, /function applyAppearance\(theme, mode\)/);
  assert.match(viewer, /next\.uiTheme/);
  assert.match(viewer, /fetch\("\/api\/info"/);
});

test("share viewer maps pointer coordinates through the contained video rect", () => {
  assert.match(viewer, /function videoPoint\(event, clamp\)/);
  assert.match(viewer, /const offsetX = \(rect\.width - visibleWidth\) \/ 2/);
  assert.match(viewer, /const offsetY = \(rect\.height - visibleHeight\) \/ 2/);
  const down = viewer.indexOf('stage.addEventListener("pointerdown"');
  const move = viewer.indexOf("sendInput(point);", down);
  const button = viewer.indexOf('sendInput({ type: "pointer-button"', down);
  assert.ok(down >= 0 && move > down && button > move);
});

test("share viewer decorative colors stay driven by the active skin", () => {
  assert.doesNotMatch(viewer, /#9ba4b2|#ccd3de|#a9c2ff/i);
  assert.match(viewer, /muted: "var\(--faint\)"/);
  assert.match(viewer, /\.viewer-window-bar i\s*\{[^}]*background:\s*var\(--line-strong\)/);
  assert.match(viewer, /\.viewer-window-lines i:nth-child\(1\)\s*\{[^}]*background:\s*var\(--accent\)/);
});

test("share viewer reconnects by itself after a drop and ends the session when the user disconnects", () => {
  // AirHand 式无感重连(2026-12-30): 非自愿掉线按 1/2/4/8s 退避自动重连, 宿主回状态即复位
  assert.match(viewer, /const RECONNECT_DELAYS_MS = \[1000, 2000, 4000, 8000\]/);
  assert.match(viewer, /function scheduleReconnect\(/);
  assert.match(viewer, /if \(!closedByUser && snapshot\?\.state !== "ended"\) \{[\s\S]*?scheduleReconnect\(\);/);
  assert.match(viewer, /if \(message\.type === "state" && message\.session\) \{\s*reconnectAttempts = 0;/);
  // 用户点「断开」= 结束会话(viewer-ended), 不再留可恢复占位; 连接已断时用一次性短连接送达
  assert.match(viewer, /send\(\{ type: "end" \}\)/);
  assert.match(viewer, /function endSessionAndLeave\(/);
  assert.match(viewer, /markSessionEnded\("viewer-ended", ""\)/);
  assert.match(viewer, /case "viewer-ended":/);
  // 会话级重连由发起端 App 接手: 控制页收到 session-ended 即切「已结束」态
  assert.match(viewer, /markSessionEnded\(message\.reason, message\.code\)/);
});

test("share viewer joins automatically instead of showing a start button first", () => {
  // AirHand 式直连(2026-12-30): 带票据或可恢复会话时首帧即隐藏落地页, 自动 join/connect
  assert.match(viewer, /document\.documentElement\.classList\.add\("auto-join"\)/);
  assert.match(viewer, /\.auto-join \.landing \{ display: none; \}/);
  assert.match(viewer, /if \(ticket\) \{\s*\$\("ticketHint"\)\.textContent = "正在自动连接…";\s*join\(\);/);
  assert.match(viewer, /\} else if \(sessionId\) \{[\s\S]*?showSessionPlaceholder\(\);\s*connect\(\);/);
  // 失败才切回落地页给原因和出口
  assert.match(viewer, /function showLanding\(\)/);
  assert.match(viewer, /showLanding\(\);\s*\$\("ticketHint"\)\.textContent = "本次控制票据未能建立连接/);
});
