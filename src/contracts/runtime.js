// 前端边界契约: 对 Tauri IPC / HTTP 返回值做运行时归一化。
// 后端新增字段时原样保留; 关键字段类型异常时使用安全默认值, 避免模板出现 undefined/NaN。

/** @typedef {'stopped'|'running'|'stopping'} ServicePhase */

/**
 * @typedef {Object} ControlStatus
 * @property {boolean} running
 * @property {number} port
 * @property {string} ip
 * @property {ServicePhase} phase
 * @property {string} [version]
 */

/**
 * @typedef {Object} CommandResult
 * @property {boolean} ok
 * @property {number} [port]
 * @property {string} [error]
 */

const PHASES = new Set(["stopped", "running", "stopping"]);

function objectOf(raw) {
  return raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {};
}

function validPort(value) {
  return Number.isInteger(value) && value >= 0 && value <= 65535;
}

export function normalizeControlStatus(raw) {
  const source = objectOf(raw);
  const running = source.running === true;
  const phase = PHASES.has(source.phase) ? source.phase : running ? "running" : "stopped";
  return {
    ...source,
    running,
    phase,
    port: validPort(source.port) ? source.port : 0,
    ip: typeof source.ip === "string" && source.ip ? source.ip : "--",
    version: typeof source.version === "string" ? source.version : undefined,
  };
}

export function normalizeCommandResult(raw, fallbackError = "操作失败") {
  const source = objectOf(raw);
  const ok = source.ok === true;
  const result = { ...source, ok };
  if (source.port !== undefined) result.port = validPort(source.port) ? source.port : 0;
  if (!ok) result.error = typeof source.error === "string" && source.error ? source.error : fallbackError;
  return result;
}
