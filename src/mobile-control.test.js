import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

const app = readFileSync(new URL("./App.vue", import.meta.url), "utf8");
const source = app.match(/^async function controlMobile\(action\) \{[\s\S]*?^\}/m)[0];

function harness({ bridge, startFails = false, userAgent = "Android" } = {}) {
  const calls = [];
  const toasts = [];
  const context = {
    navigator: { userAgent },
    window: { CCDevice: bridge?.(calls) },
    mobileShell: true,
    mobileControlBusy: { value: false },
    mobileBootFailed: { value: false },
    mobileStopped: { value: false },
    running: { value: true },
    offline: { value: false },
    serverAddr: { value: "127.0.0.1:8080" },
    bootGeneration: 0,
    resetSessionState() {},
    tauriInvoke() {},
    async checkedCommand(_, cmd) {
      calls.push(cmd);
      if (startFails && cmd === "control_start_cmd") throw Error("mock start failure");
    },
    async initMobileLocal() { calls.push("probe"); return true; },
    showToast: (...args) => toasts.push(args),
    friendlyInvokeError: (e) => e.message,
    diagTick() {},
  };
  return { control: runInNewContext(`${source}\ncontrolMobile`, context), context, calls, toasts };
}

for (const startFails of [false, true]) {
  test(`Android restart ${startFails ? "failure" : "success"} never writes the stop preference`, async () => {
    const h = harness({
      startFails,
      bridge: (calls) => ({
        stopKeepAlive: () => calls.push("save stop"),
        startKeepAlive: () => calls.push("save start"),
        setKeepAlivePaused: (paused) => calls.push(paused ? "pause" : "resume"),
      }),
    });
    assert.equal(await h.control("restart"), !startFails);
    assert.deepEqual(h.calls, [
      "control_stop_cmd", "pause", "control_start_cmd",
      ...(startFails ? [] : ["resume", "probe"]),
    ]);
    assert.equal(h.context.mobileStopped.value, false);
    assert.equal(h.context.mobileBootFailed.value, startFails);
  });
}

test("legacy Android restart leaves keepalive alone and an unconfirmed stop warns", async () => {
  const h = harness({
    bridge: (calls) => ({ stopKeepAlive() { calls.push("legacy stop"); } }),
  });
  assert.equal(await h.control("restart"), true);
  assert.deepEqual(h.calls, ["control_stop_cmd", "control_start_cmd", "probe"]);
  assert.equal(await h.control("stop"), false);
  assert.equal(h.calls.at(-1), "legacy stop");
  assert.equal(h.toasts.at(-1)[1], "error");
});

for (const saved of [false, true]) {
  test(`explicit Android stop preserves live stop and reports persistence=${saved}`, async () => {
    const h = harness({ bridge: () => ({ stopKeepAlive: () => saved }) });
    assert.equal(await h.control("stop"), saved);
    assert.equal(h.context.running.value, false);
    assert.equal(h.context.mobileStopped.value, true);
    assert.equal(h.context.mobileBootFailed.value, false);
    if (saved) assert.deepEqual(h.toasts, []);
    else {
      assert.match(h.toasts[0][0], /可能自动启动/);
      assert.equal(h.toasts[0][1], "error");
    }
  });
}

test("iOS does not require the Android bridge to stop", async () => {
  const h = harness({ userAgent: "iPhone" });
  assert.equal(await h.control("stop"), true);
  assert.deepEqual(h.toasts, []);
});

test("explicit Android start probes the live service even if saving the preference fails", async () => {
  const h = harness({
    bridge: (calls) => ({ startKeepAlive() { calls.push("save start"); return false; } }),
  });
  assert.equal(await h.control("start"), false);
  assert.deepEqual(h.calls, ["control_start_cmd", "save start", "probe"]);
  assert.equal(h.context.mobileStopped.value, false);
  assert.match(h.toasts[0][0], /可能需要手动启动/);
});
