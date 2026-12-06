import { test } from "node:test";
import assert from "node:assert/strict";
import { defineLayer, createLayerRegistry } from "./app/layers.js";

function layer(name, open, { covers = true, closeLog } = {}) {
  return defineLayer(name, {
    isOpen: () => open(),
    close: () => { if (closeLog) closeLog.push(name); },
    coversChat: covers,
  });
}

test("handleEscape: 数组顺序即优先级, 关最上层后停止", () => {
  const log = [];
  const reg = createLayerRegistry([
    layer("a", () => false, { closeLog: log }),
    layer("b", () => true, { closeLog: log }),
    layer("c", () => true, { closeLog: log }),
  ]);
  assert.equal(reg.handleEscape({ key: "Escape" }), true);
  assert.deepEqual(log, ["b"]);
});

test("handleEscape: 全关时返回 false, 非 Escape 不动作", () => {
  const reg = createLayerRegistry([layer("a", () => false)]);
  assert.equal(reg.handleEscape({ key: "Escape" }), false);
  assert.equal(reg.handleEscape({ key: "Enter" }), false);
  assert.equal(reg.handleEscape(undefined), false);
});

test("coversChat: 只聚合 coversChat=true 且开着的层", () => {
  const reg = createLayerRegistry([
    layer("cover", () => true, { covers: true }),
    layer("noCover", () => true, { covers: false }),
  ]);
  assert.equal(reg.coversChat(), true);
  const reg2 = createLayerRegistry([
    layer("cover", () => false, { covers: true }),
    layer("noCover", () => true, { covers: false }),
  ]);
  assert.equal(reg2.coversChat(), false);
});

test("coversChat: 函数型每次求值(运行时状态判定, 如文件面板窄/宽切换)", () => {
  let sheet = false;
  const reg = createLayerRegistry([
    defineLayer("filePanel", {
      isOpen: () => true,
      close: () => {},
      coversChat: () => sheet,
    }),
  ]);
  assert.equal(reg.coversChat(), false);
  sheet = true;
  assert.equal(reg.coversChat(), true);
});

test("defineLayer: coversChat 非布尔/函数即抛错", () => {
  assert.throws(() => defineLayer("z", { isOpen: () => true, close: () => {}, coversChat: "yes" }), TypeError);
});

test("defineLayer: coversChat 缺省 true(漏登记宁保留未读不误清)", () => {
  const l = defineLayer("x", { isOpen: () => true, close: () => {} });
  assert.equal(l.coversChat, true);
});

test("defineLayer: 重复 name 与非法 isOpen/close 即抛错(启动期拦截)", () => {
  assert.throws(() => createLayerRegistry([layer("x", () => false), layer("x", () => false)]), /重复注册弹层/);
  assert.throws(() => defineLayer("", { isOpen: () => true, close: () => {} }), TypeError);
  assert.throws(() => defineLayer("y", { close: () => {} }), TypeError);
});

test("openLayers: 列出当前开着的层名(诊断用)", () => {
  const reg = createLayerRegistry([layer("a", () => true), layer("b", () => false)]);
  assert.deepEqual(reg.openLayers(), ["a"]);
});
