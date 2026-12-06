// 弹层注册表: Esc 关闭顺序与"是否遮住聊天"由同一张表派生, 新弹层只登记一处。
// 约定: 数组顺序即 Esc 优先级(最上层在前); isOpen/close 均为闭包(惰性求值,
// 注册位置不受 ref 定义顺序限制); coversChat 缺省 true —— 宁可保留未读也不误清已读。
// 不依赖 Vue, 便于单测。

export function defineLayer(name, { isOpen, close, coversChat = true } = {}) {
  if (typeof name !== "string" || !name) throw new TypeError("弹层 name 不能为空");
  if (typeof isOpen !== "function" || typeof close !== "function") {
    throw new TypeError(`弹层 ${name} 的 isOpen/close 必须是函数`);
  }
  // coversChat 允许布尔或函数(依赖运行时状态的遮挡判定, 如按窄/宽切换的文件面板)
  if (typeof coversChat !== "boolean" && typeof coversChat !== "function") {
    throw new TypeError(`弹层 ${name} 的 coversChat 必须是布尔或函数`);
  }
  return Object.freeze({ name, isOpen, close, coversChat });
}

export function createLayerRegistry(layers) {
  const names = new Set();
  for (const l of layers) {
    if (names.has(l.name)) throw new Error(`重复注册弹层: ${l.name}`);
    names.add(l.name);
  }

  function handleEscape(e) {
    if (!e || e.key !== "Escape") return false;
    for (const layer of layers) {
      if (layer.isOpen()) { layer.close(); return true; }
    }
    return false;
  }

  function coversChat() {
    return layers.some((l) => {
      const covers = typeof l.coversChat === "function" ? l.coversChat() : l.coversChat;
      return covers && l.isOpen();
    });
  }

  function openLayers() { return layers.filter((l) => l.isOpen()).map((l) => l.name); }
  return { handleEscape, coversChat, openLayers };
}
