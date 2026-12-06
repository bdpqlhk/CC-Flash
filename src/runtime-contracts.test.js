import test from "node:test";
import assert from "node:assert/strict";
import { normalizeCommandResult, normalizeControlStatus } from "./contracts/runtime.js";

test("control status is normalized without dropping extension fields", () => {
  const config = { poll: { status: 2500 } };
  const raw = { running: true, port: 1688, ip: "192.168.1.2", version: "1.3.2", config, pin: "123456" };
  const result = normalizeControlStatus(raw);
  assert.deepEqual(result, { ...raw, phase: "running" });
  assert.equal(result.config, config);
  assert.equal(raw.phase, undefined);
});

test("missing or malformed status fields get safe values", () => {
  for (const raw of [null, undefined, [], "bad", {}]) {
    const result = normalizeControlStatus(raw);
    assert.equal(result.running, false);
    assert.equal(result.port, 0);
    assert.equal(result.ip, "--");
    assert.equal(result.phase, "stopped");
    assert.equal(result.version, undefined);
  }
  const result = normalizeControlStatus({ running: true, port: 99999, ip: 42, phase: "unknown", version: 7 });
  assert.deepEqual(result, {
    running: true, port: 0, ip: "--", phase: "running", version: undefined,
  });
});

test("command results preserve dangerous/cancelled metadata and optional fields", () => {
  const dangerous = { ok: true, dangerous: true, cancelled: false };
  assert.deepEqual(normalizeCommandResult(dangerous), dangerous);
  const stopped = normalizeCommandResult({ ok: true });
  assert.deepEqual(stopped, { ok: true });
  assert.equal("port" in stopped, false);
  assert.deepEqual(normalizeCommandResult({ ok: true, port: "bad" }), { ok: true, port: 0 });
});

test("failed command results always carry a useful error", () => {
  assert.deepEqual(normalizeCommandResult(null, "启动失败"), { ok: false, error: "启动失败" });
  assert.deepEqual(normalizeCommandResult({ ok: false }, "启动失败"), { ok: false, error: "启动失败" });
  assert.deepEqual(normalizeCommandResult({ ok: "yes", error: 42 }, "启动失败"), { ok: false, error: "启动失败" });
});
