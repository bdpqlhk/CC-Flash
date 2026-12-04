import test from "node:test";
import assert from "node:assert/strict";
import { diagTick, diagSnapshot, diagReset } from "./diag.js";

// 兼容 node:test 环境无 localStorage: diag.js 用 try/catch 包了存储访问,
// 这里只验证内存计数/快照/重置三条主路径。
test("diag counts, keeps last error, resets clean", () => {
  diagReset();
  diagTick("a:read");
  diagTick("a:read");
  diagTick("b:probe", new Error("boom"));
  const snap = diagSnapshot();
  assert.equal(snap["a:read"].count, 2);
  assert.equal(snap["b:probe"].count, 1);
  assert.match(snap["b:probe"].last, /boom/);
  diagReset();
  assert.deepEqual(diagSnapshot(), {});
});
