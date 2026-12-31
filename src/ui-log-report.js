// 前端关键异常 → 服务日志环上报(/api/ui-log)。
// 服务端仅收回环来源并全局限流; 这里的节流防本地异常风暴(2s 至多一条)。
// 发送方(App.vue 的统一请求入口)经 setUiLogSender 注入, 注册前/上报失败一律静默 ——
// 上报路径自身不得抛错、不得打扰主流程。

let sender = null;
let lastAt = 0;

export function setUiLogSender(fn) {
  sender = fn;
}

export function reportUiError(ctx, err, level = "err") {
  try {
    const now = Date.now();
    if (now - lastAt < 2000) return;
    lastAt = now;
    const msg = String((err && (err.message || err.reason)) || err || "未知异常")
      .replace(/\s+/g, " ")
      .slice(0, 200);
    if (!sender) return;
    Promise.resolve(sender({ ctx, msg, level })).catch(() => {});
  } catch {
    // 上报自身异常直接吞掉
  }
}
