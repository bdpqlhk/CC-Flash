import test from "node:test";
import assert from "node:assert/strict";
import { translateEngineMessage } from "./app/engineMessages.js";

test("旧引擎英文协议码映射为中文; 未知与中文原样透传", () => {
  assert.equal(translateEngineMessage("frame-channel-closed"), "画面通道已断开，请重新开始投屏");
  assert.equal(translateEngineMessage("invalid-json"), "控制指令无法解析，请重新开始投屏");
  assert.equal(translateEngineMessage("version-mismatch"), "投屏引擎协议版本不匹配，请升级应用到最新版");
  assert.equal(translateEngineMessage("画面通道已断开，请重新开始投屏"), "画面通道已断开，请重新开始投屏");
  assert.equal(translateEngineMessage("未知的错误"), "未知的错误");
  assert.equal(translateEngineMessage(undefined), undefined);
});
