// 轻量 WS 事件总线: 服务端推送按 type 分发给注册的处理器(注册制, 新事件只需 on 一行)。
// 设计约束: 不依赖 Vue, 处理器异常互不阻断(单个 handler 抛错不影响其余分发),
// 未知 type 静默忽略(心跳 hb 等无注册事件走这里)。

export function createWsBus({ onError = () => {} } = {}) {
  const handlers = new Map();

  function on(type, fn) {
    if (typeof type !== "string" || !type || typeof fn !== "function") return () => {};
    let set = handlers.get(type);
    if (!set) { set = new Set(); handlers.set(type, set); }
    set.add(fn);
    let off = false;
    return () => {
      if (off) return;
      off = true;
      const cur = handlers.get(type);
      if (cur) { cur.delete(fn); if (!cur.size) handlers.delete(type); }
    };
  }

  function emit(ev) {
    if (!ev || typeof ev.type !== "string" || !ev.type) return false;
    const set = handlers.get(ev.type);
    if (!set) return false;
    for (const fn of [...set]) {
      try { fn(ev); } catch (e) { try { onError(e, ev.type); } catch (_) {} }
    }
    return true;
  }

  function handlerTypes() { return [...handlers.keys()]; }
  return { on, emit, handlerTypes };
}
