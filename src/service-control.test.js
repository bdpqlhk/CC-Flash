import test from "node:test";
import assert from "node:assert/strict";
import { optIntoLan } from "./service-control.js";

test("requested PIN is installed before saving the LAN preference", async () => {
  const calls = [];
  await optIntoLan(async (cmd, args) => {
    calls.push([cmd, args]);
    return cmd === "set_access_pin_cmd" ? { ok: true, pin: "123456" } : { ok: true, openLan: true };
  }, true, pin => calls.push(pin));
  assert.deepEqual(calls, [["set_access_pin_cmd", { enable: true }], "123456", ["set_open_lan_cmd", { open: true }]]);
});

test("a rejected, unsuccessful or malformed PIN response never enables LAN", async () => {
  for (const result of [new Error("IPC unavailable"), { ok: false, pin: "123456" }, { ok: true }, { ok: true, pin: " " }]) {
    const calls = [];
    await assert.rejects(optIntoLan(async cmd => {
      calls.push(cmd);
      if (result instanceof Error) throw result;
      return result;
    }, true, () => calls.push("installed")));
    assert.deepEqual(calls, ["set_access_pin_cmd"]);
  }
});

test("without a new PIN, enable LAN without rotating or disabling any existing PIN", async () => {
  for (const result of [{ ok: true, openLan: true }, { ok: true, openLan: false }, { ok: false }]) {
    const calls = [];
    const save = optIntoLan(async cmd => { calls.push(cmd); return result; }, false, () => calls.push("installed"));
    if (result.openLan) await save;
    else await assert.rejects(save);
    assert.deepEqual(calls, ["set_open_lan_cmd"]);
  }
});
