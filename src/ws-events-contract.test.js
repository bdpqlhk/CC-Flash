// WS 事件契约防漂移（2026-12-15）：服务端广播的业务事件 type 与前端 wsBus 注册的
// 监听 type 必须一一对应。此前只有部分契约被 contracts-sync.test.js 覆盖，事件
// type 是裸字符串约定 —— 服务端改名/新增事件时前端静默失聪（如 files:changed
// 曾在整文件直传回滚时丢失广播）。本测试从两侧源码直接提取清单比对。
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

function walk(dir, exts, out = []) {
  for (const name of readdirSync(dir)) {
    if (name === "node_modules" || name === "target" || name === "dist" || name.startsWith(".")) continue;
    const p = join(dir, name);
    const st = statSync(p);
    if (st.isDirectory()) walk(p, exts, out);
    else if (exts.some((e) => name.endsWith(e))) out.push(p);
  }
  return out;
}

// ---- 服务端广播清单（src-tauri/src/server/**/*.rs）----
// 两种广播形态：broadcast_event("type") 与 event_bus().send(json!({"type": "...", ...}))
// voice.rs 不参与：它的 {"type":"ready"/"error"/"end"} 是讯飞代理的 WS 协议帧
// （发往语音客户端），不是事件总线广播，前端经 useXfyunVoice 消费而非 wsBus。
const serverFiles = walk(join(root, "src-tauri", "src", "server"), [".rs"])
  .filter((p) => !p.endsWith("voice.rs"));
const serverTypes = new Set();
const broadcastRe = /broadcast_event\(\s*"([^"]+)"/g;
const jsonTypeRe = /json!\(\s*\{\s*"type"\s*:\s*"([^"]+)"/g;
// chat.rs 手工拼的两类帧（心跳/慢消费者全量同步信号）是转义字面量形态
// `"{\"type\":\"hb\"}"`，上面两个正则都匹配不到 —— 用转义形态正则单独提取。
// 捕获组排除 {} 与反斜杠：ws.rs 的 format! 模板 `{"type":"{kind}"}` 与
// tests.rs 的断言字符串不会被误配成事件名。
const literalTypeRe = /\{\\"type\\":\\"([^"\\{}]+)\\"/g;
for (const p of serverFiles) {
  const src = readFileSync(p, "utf8");
  for (const m of src.matchAll(broadcastRe)) serverTypes.add(m[1]);
  for (const m of src.matchAll(jsonTypeRe)) serverTypes.add(m[1]);
  for (const m of src.matchAll(literalTypeRe)) serverTypes.add(m[1]);
}

// ---- 前端监听清单（src/**/*.js|vue，排除测试文件）----
const feFiles = walk(join(root, "src"), [".js", ".vue"]).filter((p) => !p.endsWith(".test.js"));
const feListenTypes = new Set();
const feEmitTypes = new Set();
const onRe = /wsBus\.on\(\s*"([^"]+)"/g;
const emitRe = /wsBus\.emit\(\s*\{\s*type:\s*"([^"]+)"/g;
for (const p of feFiles) {
  const src = readFileSync(p, "utf8");
  for (const m of src.matchAll(onRe)) feListenTypes.add(m[1]);
  for (const m of src.matchAll(emitRe)) feEmitTypes.add(m[1]);
}
// ws-bus.js 工厂内的 emit 是运行时分发（type 由调用方给），前端本地合成事件走
// wsBus.emit({ type: "ws:open" })（App.vue connectWs）—— emitRe 已覆盖。

test("服务端广播的业务事件清单非空（正则未失配）", () => {
  for (const t of ["chat:new", "chat:changed", "files:changed", "devices:changed",
    "clipboard:changed", "status:up", "status:down", "hb", "sync:needed"]) {
    assert.ok(serverTypes.has(t), `服务端清单缺少 ${t} —— 广播点改名或正则失配`);
  }
});

test("前端每个 wsBus.on 监听的事件都有来源（服务端广播或前端本地合成）", () => {
  const sources = new Set([...serverTypes, ...feEmitTypes]);
  for (const t of feListenTypes) {
    assert.ok(sources.has(t), `前端监听 "${t}" 但服务端从不广播、前端也从不合成 —— 事件将永久失聪`);
  }
});

test("服务端广播的业务事件都有前端消费者（hb/sync:needed 等协议帧除外）", () => {
  const protocolFrames = new Set(["hb", "sync:needed"]);   // 心跳无监听；sync:needed 有监听也参与比对
  for (const t of serverTypes) {
    if (protocolFrames.has(t) && !feListenTypes.has(t)) continue;   // hb: 前端 lastWsMsg 直接读, 不经 bus
    assert.ok(feListenTypes.has(t), `服务端广播 "${t}" 但前端无 wsBus.on 监听 —— 各端界面将停更`);
  }
});

test("sync:needed 必须有前端监听（慢消费者全量同步依赖它）", () => {
  assert.ok(feListenTypes.has("sync:needed"), "sync:needed 无监听: 广播积压后界面永久停旧状态");
});
