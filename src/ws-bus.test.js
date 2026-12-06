import { test } from "node:test";
import assert from "node:assert/strict";
import { createWsBus } from "./ws-bus.js";

test("on/emit: 同 type 多处理器按注册序全部执行", () => {
  const bus = createWsBus();
  const seen = [];
  bus.on("chat:new", () => seen.push("a"));
  bus.on("chat:new", () => seen.push("b"));
  const handled = bus.emit({ type: "chat:new" });
  assert.equal(handled, true);
  assert.deepEqual(seen, ["a", "b"]);
});

test("emit: 未知 type 返回 false 且不抛错(心跳路径)", () => {
  const bus = createWsBus();
  assert.equal(bus.emit({ type: "hb" }), false);
  assert.equal(bus.emit({}), false);
  assert.equal(bus.emit(null), false);
  assert.equal(bus.emit("chat:new"), false);
});

test("emit: 单个处理器抛错不阻断其余处理器, 错误进 onError", () => {
  const errors = [];
  const bus = createWsBus({ onError: (e, type) => errors.push([e.message, type]) });
  const seen = [];
  bus.on("files:changed", () => { throw new Error("boom"); });
  bus.on("files:changed", (ev) => seen.push(ev.action));
  assert.equal(bus.emit({ type: "files:changed", action: "uploaded" }), true);
  assert.deepEqual(seen, ["uploaded"]);
  assert.deepEqual(errors, [["boom", "files:changed"]]);
});

test("on 返回退订函数: 二次退订安全, 空组自动回收", () => {
  const bus = createWsBus();
  const seen = [];
  const off = bus.on("chat:changed", () => seen.push(1));
  off(); off();
  assert.equal(bus.emit({ type: "chat:changed" }), false);
  assert.deepEqual(seen, []);
  assert.deepEqual(bus.handlerTypes(), []);
});

test("处理器收到完整事件对象(ev.action 等附加字段透传)", () => {
  const bus = createWsBus();
  let got = null;
  bus.on("files:changed", (ev) => { got = ev; });
  bus.emit({ type: "files:changed", action: "uploaded", name: "x.zip" });
  assert.equal(got.action, "uploaded");
  assert.equal(got.name, "x.zip");
});
