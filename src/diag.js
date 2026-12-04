// 统一诊断打点(2026-12-04, 审查 P2-11): 空 catch 不再完全无信号 ——
// 常规运行零开销(仅内存计数), 开启 wft-diag=1 后 console.debug 并持久化计数,
// 设置页「诊断与日志」可读快照。语义: 只打点, 不改任何 catch 的控制流。
const KEYS = new Map();          // key -> count
const LAST_ERR = new Map();      // key -> 最近一条错误消息
const MAX_KEYS = 200;

function enabled() {
  try { return localStorage.getItem("wft-diag") === "1"; } catch (e) { return false; }
}

export function diagTick(key, err) {
  KEYS.set(key, (KEYS.get(key) || 0) + 1);
  if (err) {
    const msg = String((err && err.message) || err);
    LAST_ERR.set(key, msg.slice(0, 120));
  }
  // 只保留最近使用过的 key, 防长会话内存无界
  if (KEYS.size > MAX_KEYS) {
    const first = KEYS.keys().next().value;
    KEYS.delete(first);
    LAST_ERR.delete(first);
  }
  if (enabled()) {
    // eslint-disable-next-line no-console
    console.debug("[diag]", key, err || "", KEYS.get(key));
    try {
      localStorage.setItem("wft-diag-counts", JSON.stringify(diagSnapshot()));
    } catch (e) { /* 存储满等: 打点本身不得抛错 */ }
  }
}

export function diagSnapshot() {
  const out = {};
  for (const [k, v] of KEYS) out[k] = { count: v, last: LAST_ERR.get(k) || "" };
  return out;
}

export function diagReset() {
  KEYS.clear();
  LAST_ERR.clear();
  try { localStorage.removeItem("wft-diag-counts"); } catch (e) { /* 同上 */ }
}
