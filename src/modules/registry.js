// 轻量模块注册表: 统一视图 id、旧入口别名、环境可用性与标题来源。
// 不依赖 Vue, 便于单测和后续新模块接入。

export const DEFAULT_VIEW = "transfer";

function normalizeId(value) {
  return typeof value === "string" ? value.trim() : "";
}

function isAvailable(module, context) {
  return typeof module.available !== "function" || module.available(context) !== false;
}

export function defineModule(id, definition = {}) {
  const key = normalizeId(id);
  if (!key) throw new TypeError("模块 id 不能为空");
  return Object.freeze({
    id: key,
    title: typeof definition.title === "string" && definition.title.trim() ? definition.title.trim() : key,
    aliases: Object.freeze((Array.isArray(definition.aliases) ? definition.aliases : []).map(normalizeId).filter(Boolean)),
    order: Number.isFinite(definition.order) ? definition.order : 0,
    navigation: definition.navigation !== false,
    available: typeof definition.available === "function" ? definition.available : null,
  });
}

export function createModuleRegistry(modules, context = {}) {
  const byId = new Map();
  const aliases = new Map();
  const ordered = [...modules].sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  for (const module of ordered) {
    if (byId.has(module.id)) throw new Error(`重复注册模块: ${module.id}`);
    if (aliases.has(module.id) && aliases.get(module.id) !== module.id) {
      throw new Error(`模块别名冲突: ${module.id}`);
    }
    byId.set(module.id, module);
    aliases.set(module.id, module.id);
    for (const alias of module.aliases) {
      if (aliases.has(alias) && aliases.get(alias) !== module.id) {
        throw new Error(`模块别名冲突: ${alias}`);
      }
      aliases.set(alias, module.id);
    }
  }
  if (!byId.has(DEFAULT_VIEW)) throw new Error(`缺少默认模块: ${DEFAULT_VIEW}`);

  function resolve(input, overrides = {}) {
    const requested = normalizeId(input);
    const id = aliases.get(requested) || requested;
    const module = byId.get(id);
    const merged = { ...context, ...overrides };
    return module && isAvailable(module, merged) ? module.id : DEFAULT_VIEW;
  }

  function get(id) {
    return byId.get(normalizeId(id)) || null;
  }

  function title(id, fallback = "") {
    return get(id)?.title || fallback;
  }

  function isVisible(id, overrides = {}) {
    const module = get(id);
    return !!module && module.navigation && isAvailable(module, { ...context, ...overrides });
  }

  return Object.freeze({ resolve, get, title, isVisible, modules: Object.freeze(ordered) });
}
