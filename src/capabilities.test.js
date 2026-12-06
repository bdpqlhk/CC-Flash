import { test } from "node:test";
import assert from "node:assert/strict";
import { deriveCapabilities } from "./capabilities.js";

test("主窗桌面壳: 剪贴板/插件/发现全开", () => {
  const cap = deriveCapabilities({ isDesktop: true, isRealDesktop: true, isQrPetWindow: false });
  assert.equal(cap.desktopShell, true);
  assert.equal(cap.clipboardSync, true);
  assert.equal(cap.desktopPlugins, true);
  assert.equal(cap.discovery, true);
  assert.equal(cap.qrPetWindow, false);
});

test("悬浮球窗: 剪贴板/发现关闭, 插件按真实桌面保留", () => {
  const cap = deriveCapabilities({ isDesktop: true, isRealDesktop: true, isQrPetWindow: true });
  assert.equal(cap.desktopShell, false);
  assert.equal(cap.clipboardSync, false);
  assert.equal(cap.discovery, false);
  assert.equal(cap.qrPetWindow, true);
});

test("移动壳(iOS/Android Tauri): isDesktop 真但插件不可用", () => {
  const cap = deriveCapabilities({ isDesktop: true, isRealDesktop: false, isQrPetWindow: false });
  assert.equal(cap.desktopShell, true);
  assert.equal(cap.clipboardSync, true);
  assert.equal(cap.desktopPlugins, false);
});

test("浏览器(无 Tauri): 一切壳能力关闭", () => {
  const cap = deriveCapabilities({ isDesktop: false, isRealDesktop: false, isQrPetWindow: false });
  assert.equal(cap.desktopShell, false);
  assert.equal(cap.clipboardSync, false);
  assert.equal(cap.discovery, false);
  assert.equal(cap.desktopPlugins, false);
});

test("缺参按 false 处理(防御 undefined)", () => {
  const cap = deriveCapabilities({});
  assert.equal(cap.desktopShell, false);
  assert.equal(cap.qrPetWindow, false);
});
