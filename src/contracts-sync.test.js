// 契约防漂移: contracts.rs 的结构字段与本测试内的快照清单强相等 ——
// 任何字段增删都会让本测试变红, 强制走一次"有意识的契约变更"(同步前端归一化器/消费点)。
// 同时守护 runtime.js 对运行时契约(ServiceSnapshot/CommandResult/ServicePhase)的覆盖。
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUST = readFileSync(join(HERE, "../src-tauri/src/server/contracts.rs"), "utf8");
const RUNTIME = readFileSync(join(HERE, "./contracts/runtime.js"), "utf8");

const snakeToCamel = (s) => s.replace(/_([a-z])/g, (_, c) => c.toUpperCase());

// 从 contracts.rs 提取 serde camelCase 结构的字段(camelCase 序列化后的名字)
function parseStructs(source) {
  const structs = {};
  const structRe = /pub struct (\w+)\s*\{([^}]*)\}/g;
  let m;
  while ((m = structRe.exec(source)) !== null) {
    const fields = [];
    const fieldRe = /pub (\w+)\s*:/g;
    let f;
    while ((f = fieldRe.exec(m[2])) !== null) fields.push(snakeToCamel(f[1]));
    structs[m[1]] = fields;
  }
  return structs;
}

function parseEnumVariants(source, enumName) {
  const re = new RegExp(`pub enum ${enumName}\\s*\\{([^}]*)\\}`);
  const m = re.exec(source);
  if (!m) return [];
  return [...m[1].matchAll(/\b([A-Z]\w+)\b/g)].map((x) => x[1].toLowerCase());
}

// 快照: 当前已确认的契约面。变更 contracts.rs 字段时必须同步更新这里并核对前端。
const EXPECTED = {
  ServiceSnapshot: ["running", "port", "ip", "phase"],
  FrontendConfig: ["nickMax", "msgMax", "defaultNick", "chatMax", "poll"],
  PollIntervals: ["chat", "files", "status", "logs"],
  InfoResponse: [
    "ip", "port", "running", "phase", "version", "config",
    "pinEnabled", "openLan", "lanActive", "uiTheme", "uiMode",
  ],
  ControlStatusResponse: [
    "running", "port", "ip", "phase", "share", "free", "total", "version", "config",
    "pinEnabled", "openLan", "lanActive", "pin", "error",
  ],
  CommandResult: ["ok", "port", "error"],
  VoiceStatus: ["configured"],
};

test("contracts.rs 字段与快照清单强相等(字段增删必须走有意识的契约变更)", () => {
  const parsed = parseStructs(RUST);
  for (const [name, expected] of Object.entries(EXPECTED)) {
    assert.ok(parsed[name], `contracts.rs 缺少结构 ${name}`);
    assert.deepEqual(parsed[name], expected, `结构 ${name} 字面漂移: 实际 ${JSON.stringify(parsed[name])}`);
  }
  const extra = Object.keys(parsed).filter((k) => !EXPECTED[k]);
  assert.deepEqual(extra, [], `contracts.rs 出现未登记的结构: ${extra.join(", ")}`);
});

test("runtime.js 覆盖 ServiceSnapshot 全部字段", () => {
  for (const field of EXPECTED.ServiceSnapshot) {
    assert.ok(RUNTIME.includes(field), `runtime.js 未处理契约字段: ${field}`);
  }
});

test("runtime.js 覆盖 CommandResult 全部字段", () => {
  for (const field of EXPECTED.CommandResult) {
    assert.ok(RUNTIME.includes(field), `runtime.js 未处理契约字段: ${field}`);
  }
});

test("useXfyunVoice.js 覆盖 VoiceStatus 全部字段", () => {
  const voice = readFileSync(join(HERE, "./app/useXfyunVoice.js"), "utf8");
  for (const field of EXPECTED.VoiceStatus) {
    assert.ok(voice.includes(field), `useXfyunVoice.js 未处理契约字段: ${field}`);
  }
});

test("ServicePhase 枚举与 runtime.js PHASES 白名单一致", () => {
  const variants = parseEnumVariants(RUST, "ServicePhase");
  assert.deepEqual(variants.sort(), ["running", "stopped", "stopping"]);
  for (const v of variants) {
    assert.ok(RUNTIME.includes(`"${v}"`), `runtime.js PHASES 缺少阶段: ${v}`);
  }
});
