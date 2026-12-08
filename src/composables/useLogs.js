// 服务中心日志 composable: 拉取/过滤/渲染富化/清空/导出(诊断包与日志文件)。
// 依赖经参数注入(logs/view/api), 不依赖组件作用域。

import { ref, computed, watch, nextTick } from "vue";
import { API } from "../config.js";
import { diagSnapshot } from "../diag.js";

export function useLogs({
  diagTick, showToast, apiFetch, apiBase, tauriInvoke, isDesktop, isRealDesktop,
  logs, view, fmtSize,
}) {
  const logsBox = ref(null);
  const logQuery = ref("");
  const filteredLogs = computed(() => {
    const terms = logQuery.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (!terms.length) return logs.value;
    return logs.value.filter((e) => {
      const hay = `${e.ts} ${lvlName(e.level)} ${e.loc} ${e.msg}`.toLowerCase();
      return terms.every((t) => hay.includes(t));
    });
  });
  /* 只渲染最近 300 行: 2000 行 × 每 2s 全量 v-html 重排会让服务中心页持续占满 CPU */
  const visibleLogs = computed(() => {
    const arr = filteredLogs.value;
    return arr.length > 300 ? arr.slice(-300) : arr;
  });
  watch(logQuery, () => {
    nextTick(() => {
      const b = logsBox.value;
      if (b) b.scrollTop = b.scrollHeight;   // 过滤后定位到最新匹配
    });
  });
  let logsSeq = 0;
  async function refreshLogs() {
    // 只在服务中心页在台前时拉取: 日志面板仅此页展示, 其余视图每 2s 空拉+全量重排是纯浪费
    if (view.value !== "service") return;
    const seq = ++logsSeq;   // 慢盘下响应可超 2s: 旧响应不得覆盖新日志(审查 F3-21)
    try {
      // 贴底跟随: 更新前沿在底部附近才自动滚到最新; 用户上翻看历史时不打扰
      const box = logsBox.value;
      const stick = !box || box.scrollHeight - box.scrollTop - box.clientHeight < 48;
      const r = await apiFetch(apiBase.value + API.logs);
      if (!r.ok) return;   // 5xx 时 d.logs 为 undefined, 直接 return 避免日志面板被清空一拍
      const d = await r.json();
      if (seq !== logsSeq) return;
      logs.value = d.logs || [];
      if (stick) nextTick(() => { const b = logsBox.value; if (b) b.scrollTop = b.scrollHeight; });
    } catch (e) { diagTick("app:catch", e); }
  }
  /* 切入服务中心立即补一拉, 不等下一个 2s 轮询(期间日志可能已滚动很多条) */
  watch(() => view.value, (v) => { if (v === "service" && isRealDesktop) refreshLogs(); });
  /* 日志行富化: 服务端已消毒(剥 CR/LF/截断), 前端先转义再上色 —— method 词高亮、
     "→ NNN" 状态码按首位着色(2xx/3xx 绿、4xx/5xx 红)。v-html 前必须转义 */
  function escLog(s) {
    return String(s).replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }
  function logHtml(m) {
    let s = escLog(m);
    s = s.replace(/(^|·\s)((?:GET|POST|PUT|DELETE)\b)/g, '$1<span class="log-method">$2</span>');
    s = s.replace(/→\s?(\d{3})/g, (m0, code) => {
      const cls = code[0] === "4" || code[0] === "5" ? "st-bad" : code[0] === "2" || code[0] === "3" ? "st-ok" : "";
      return cls ? `→ <span class="log-st ${cls}">${code}</span>` : m0;
    });
    return s;
  }
  /* 级别名映射(loguru 命名): info→INFO / ok→SUCCESS / warn→WARNING / err→ERROR */
  const LVL_NAMES = { info: "INFO", ok: "SUCCESS", warn: "WARNING", err: "ERROR" };
  function lvlName(l) {
    return LVL_NAMES[l] || String(l || "?").toUpperCase();
  }

  // 修复既有缺陷: 原版 showDiagCounts 字面嵌套在 clearLogs 函数体内, 而 template
  // 的"诊断计数"按钮直接调用它 —— setup 作用域里不存在该绑定, 点击必报
  // "showDiagCounts is not defined"。提升为同级函数, 按钮与 return 绑定才成立。
  function showDiagCounts() {
    const snap = diagSnapshot();
    const keys = Object.keys(snap);
    if (!keys.length) {
      showToast("暂无打点。写入 localStorage wft-diag=1 后开启记录", "success");
      return;
    }
    const top = keys.sort((a, b) => snap[b].count - snap[a].count).slice(0, 5)
      .map((k) => `${k}×${snap[k].count}${snap[k].last ? "：" + snap[k].last : ""}`).join("\n");
    showToast(`前端诊断计数（前 5 / ${keys.length}）\n${top}`, "success", { ms: 4200 });
  }

  async function clearLogs() {
    try {
      if (isDesktop) await tauriInvoke("control_clear_logs_cmd");
      else await apiFetch(apiBase.value + API.logsClear, { method: "POST" });
      logs.value = [];
      logQuery.value = "";
      showToast("日志已清空");
    } catch (e) {
      showToast("清空日志失败", "error");
    }
  }

  /* 诊断/日志导出: 保存对话框由 dialog 插件按需加载, 不进入首屏 chunk */
  const exportingDiag = ref(false);
  const exportingLogs = ref(false);
  function exportStamp() {
    const d = new Date();
    const p = (n) => String(n).padStart(2, "0");
    return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}`;
  }
  async function exportDiagnostics() {
    if (!isRealDesktop || exportingDiag.value) return;
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({
        title: "保存诊断包",
        defaultPath: `CC Flash-diagnostics-${exportStamp()}.zip`,
        filters: [{ name: "ZIP 诊断包", extensions: ["zip"] }],
      });
      if (!path) return;
      exportingDiag.value = true;
      const d = await tauriInvoke("export_diagnostics_cmd", { path });
      if (d && d.ok) showToast(`诊断包已导出 · ${fmtSize(d.bytes || 0)}`);
      else showToast((d && d.error) || "诊断包导出失败", "error");
    } catch (e) {
      showToast("诊断包导出失败", "error");
    } finally {
      exportingDiag.value = false;
    }
  }
  async function exportLogs() {
    if (!isRealDesktop || exportingLogs.value) return;
    if (!logs.value.length) { showToast("暂无日志可导出", "error"); return; }
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({
        title: "导出日志",
        defaultPath: `CC Flash-${exportStamp()}.log`,
        filters: [{ name: "日志文件", extensions: ["log"] }],
      });
      if (!path) return;
      exportingLogs.value = true;
      const text = logs.value.map((e) => `${e.ts} [${lvlName(e.level)}] ${e.loc} - ${e.msg}`).join("\n") + "\n";
      const d = await tauriInvoke("save_text_file_cmd", { path, content: text });
      if (d && d.ok) showToast(`日志已导出 · ${logs.value.length} 条`);
      else showToast((d && d.error) || "日志导出失败", "error");
    } catch (e) {
      showToast("日志导出失败", "error");
    } finally {
      exportingLogs.value = false;
    }
  }
  return {
    logsBox, logQuery, filteredLogs, visibleLogs, refreshLogs,
    escLog, logHtml, lvlName, clearLogs, showDiagCounts,
    exportingDiag, exportingLogs, exportDiagnostics, exportLogs,
  };
}
