// 服务中心日志 composable: 拉取/过滤/渲染富化/清空/导出(诊断包与日志文件)。
// 依赖经参数注入(logs/view/api), 不依赖组件作用域。

import { ref, computed, watch, nextTick } from "vue";
import { API } from "../config.js";

export function useLogs({
  diagTick, showToast, apiFetch, apiBase, tauriInvoke, isDesktop, isRealDesktop,
  logs, view, fmtSize,
}) {
  const logsBox = ref(null);
  const logQuery = ref("");
  /* 级别筛选: all / warn(警告) / err(错误); 模块筛选: ""(全部) 或具体模块名 */
  const logLevel = ref("all");
  const logModule = ref("");
  /* 模块下拉(自定义菜单, 与侧栏导航同款图标+文字语言; 原生 select 样式丑被否) */
  const logModuleMenuOpen = ref(false);
  function pickLogModule(m) {
    logModule.value = m;
    logModuleMenuOpen.value = false;
  }
  /* 模块 → 线条图标(24 viewBox, stroke 由模板统一给): 与侧栏导航同一套设计语言。
     兜底空方块; 新增模块名先补这里, 否则菜单里显示空方块 */
  const MODULE_ICONS = {
    "全部模块": '<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>',
    "文件传输": '<path d="M22 2L11 13"/><path d="M22 2l-7 20-4-9-9-4z"/>',
    "设备发现": '<circle cx="12" cy="12" r="2"/><path d="M16.24 7.76a6 6 0 0 1 0 8.49"/><path d="M7.76 16.25a6 6 0 0 1 0-8.49"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/><path d="M4.93 19.07a10 10 0 0 1 0-14.14"/>',
    "访问安全": '<path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/>',
    "聊天": '<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>',
    "剪贴板": '<rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>',
    "手机操控": '<rect x="7" y="2" width="10" height="20" rx="2.5"/><circle cx="12" cy="12" r="1.6"/><path d="M12 8.6v-1"/><path d="M12 15.4v1"/>',
    "手机投屏": '<rect x="7" y="2" width="10" height="20" rx="2.5"/><path d="M9.5 6.5h5"/><path d="M12 18h.01"/>',
    "投屏组件": '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="M7 10l5 5 5-5"/><path d="M12 15V3"/>',
    "屏幕共享": '<rect x="3" y="4" width="18" height="12.5" rx="2"/><path d="M8.5 21h7"/><path d="M12 16.5V21"/>',
    "实时通道": '<path d="M13 2L3 14h9l-1 8 10-12h-9l1-8z"/>',
    "诊断": '<path d="M22 12h-4l-3 9L9 3l-3 9H2"/>',
    "语音转写": '<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><path d="M12 19v3"/>',
    "文字识别": '<path d="M3 7V5a2 2 0 0 1 2-2h2"/><path d="M17 3h2a2 2 0 0 1 2 2v2"/><path d="M21 17v2a2 2 0 0 1-2 2h-2"/><path d="M7 21H5a2 2 0 0 1-2-2v-2"/><path d="M7 12h10"/>',
    "页面服务": '<circle cx="12" cy="12" r="10"/><path d="M2 12h20"/><path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z"/>',
    "日志": '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/><path d="M9 13h6"/><path d="M9 17h6"/>',
    "服务": '<rect x="3.5" y="4" width="17" height="6.5" rx="1.8"/><rect x="3.5" y="13.5" width="17" height="6.5" rx="1.8"/><path d="M6.6 7.2h.01"/><path d="M6.6 16.7h.01"/>',
  };
  function modIcon(name) {
    return MODULE_ICONS[name] || '<rect x="4" y="4" width="16" height="16" rx="2"/>';
  }
  /* 级别名: 面板显示中文(通俗), 导出/日志文件用英文 tag(loguru 惯例)。
     搜索 hay 同时含中英文, 搜"错误"或"ERROR"都能命中 */
  const LVL_NAMES = { info: "信息", ok: "成功", warn: "警告", err: "错误" };
  const LVL_TAGS = { info: "INFO", ok: "SUCCESS", warn: "WARNING", err: "ERROR" };
  function lvlName(l) {
    return LVL_NAMES[l] || String(l || "?").toUpperCase();
  }
  function lvlTag(l) {
    return LVL_TAGS[l] || String(l || "?").toUpperCase();
  }
  /* 模块下拉选项: 从当前日志里取出现过的模块名(后端 module_of 的中文标签) */
  const logModules = computed(() => {
    const set = new Set();
    for (const e of logs.value) if (e.module) set.add(e.module);
    return [...set];
  });
  const filteredLogs = computed(() => {
    if (logLevel.value !== "all" || logModule.value) {
      return logs.value.filter(
        (e) =>
          (logLevel.value === "all" || e.level === logLevel.value) &&
          (!logModule.value || e.module === logModule.value),
      );
    }
    return logs.value;
  });
  /* 文本搜索独立于级别/模块筛选叠加(三级筛选 AND 组合) */
  const searchedLogs = computed(() => {
    const terms = logQuery.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (!terms.length) return filteredLogs.value;
    return filteredLogs.value.filter((e) => {
      const hay = `${e.ts} ${lvlTag(e.level)} ${lvlName(e.level)} ${e.module || ""} ${e.loc} ${e.msg}`.toLowerCase();
      return terms.every((t) => hay.includes(t));
    });
  });
  /* 只渲染最近 300 行: 2000 行 × 每 2s 全量 v-html 重排会让服务中心页持续占满 CPU */
  const RENDER_MAX = 300;
  const visibleLogs = computed(() => {
    const arr = searchedLogs.value;
    return arr.length > RENDER_MAX ? arr.slice(-RENDER_MAX) : arr;
  });
  const showTailHint = computed(() => searchedLogs.value.length > RENDER_MAX);
  /* 同日折叠: 只显示时分秒, 跨天补日期分隔条(导出/悬浮仍是全量时间戳) */
  function dayOf(e) {
    return e.ts && e.ts.length >= 10 ? e.ts.slice(0, 10) : "";
  }
  function timeOf(e) {
    return e.ts && e.ts.length >= 19 ? e.ts.slice(11) : (e.ts || "");
  }
  watch([logQuery, logLevel, logModule], () => {
    nextTick(() => {
      const b = logsBox.value;
      if (b) b.scrollTop = b.scrollHeight;   // 筛选变化后定位到最新匹配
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
  /* 日志行富化: 服务端已消毒(剥 CR/LF/截断), 前端先转义再上色 ——
     "→ NNN" 状态码按首位着色(2xx/3xx 绿、4xx/5xx 红; 失败请求后端已整行记 err 级) */
  function escLog(s) {
    return String(s).replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }
  function logHtml(m) {
    let s = escLog(m);
    /* 未知路径的回退行保留 method 高亮; 动词化行不含 GET/POST 前缀, 不受影响 */
    s = s.replace(/(^|·\s)((?:GET|POST|PUT|DELETE)\b)/g, '$1<span class="log-method">$2</span>');
    s = s.replace(/→\s?(\d{3})/g, (m0, code) => {
      const cls = code[0] === "4" || code[0] === "5" ? "st-bad" : code[0] === "2" || code[0] === "3" ? "st-ok" : "";
      return cls ? `→ <span class="log-st ${cls}">${code}</span>` : m0;
    });
    return s;
  }


  async function clearLogs() {
    try {
      if (isDesktop) await tauriInvoke("control_clear_logs_cmd");
      else {
        const r = await apiFetch(apiBase.value + API.logsClear, { method: "POST" });
        if (r && !r.ok) throw new Error(`清空日志失败(HTTP ${r.status})`);
      }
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
      /* 头部带版本/平台/导出时间: 跨机器排查不用猜日志来自哪一版(诊断包同理) */
      let version = "?";
      try {
        const { getVersion } = await import("@tauri-apps/api/app");
        version = (await getVersion()) || "?";
      } catch (e) { /* 非 Tauri 上下文: 保持 "?" */ }
      const now = new Date();
      const p = (n) => String(n).padStart(2, "0");
      const when = `${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())} ${p(now.getHours())}:${p(now.getMinutes())}:${p(now.getSeconds())}`;
      const header = `# CC-Flash 日志导出 · 版本 ${version} · 导出时间 ${when} · 共 ${logs.value.length} 条（环形缓冲，仅最近 2000 条）\n`;
      const text = header + logs.value
        .map((e) => `${e.ts} [${lvlTag(e.level)}] [${e.module || "?"}] ${e.loc} - ${e.msg}`)
        .join("\n") + "\n";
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
    logsBox, logQuery, logLevel, logModule, logModules, logModuleMenuOpen, pickLogModule, modIcon,
    searchedLogs, visibleLogs, showTailHint, RENDER_MAX,
    dayOf, timeOf, refreshLogs,
    logHtml, lvlName, clearLogs,
    exportingDiag, exportingLogs, exportDiagnostics, exportLogs,
  };
}
