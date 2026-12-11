import test from "node:test";
import assert from "node:assert/strict";
import { useTransferHistory } from "./composables/useTransferHistory.js";

// 回归: 回执序号必须以函数暴露。曾经把数值解构到 App.vue 的 const 绑定后再 ++,
// WKWebView 抛 "Attempted to assign to readonly property."(直发发送完成即报错)。
test("receipt seq is a function and never a const number binding", () => {
  const t = useTransferHistory({
    diagTick: () => {},
    tauriInvoke: async () => ({ ok: false }),
    isDesktop: false,
    appConfirm: async () => true,
    showToast: () => {},
    clampChars: (s) => String(s),
  });
  assert.equal(typeof t.nextDirectReceiptSeq, "function");
  assert.equal(t.directReceiptSeq, undefined);
  assert.equal(t.nextDirectReceiptSeq(), 1);
  assert.equal(t.nextDirectReceiptSeq(), 2);
});
