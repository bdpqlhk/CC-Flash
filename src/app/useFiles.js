// 文件列表读侧单源: loadFiles(轮询/WS/手动刷新合流入口)、远端文件→时间线卡片派生、
// 删除同步、分页与选中清理。上传队列(uploads/XHR)属写侧工作流, 仍归 App.vue(B2 残留)。
// 与 useChat 同款约定: sessionEpoch 经 getter 注入; 跨域可写 ref 由宿主所有、注入可写引用;
// knownFileNames(基线快照)是本模块内部状态, 会话重置经 resetFileBaseline() 归零。
import { nextTick, ref } from "vue";
import { API, REFRESH_SPIN_MS } from "../config.js";
import { sameFileScope } from "./fileScope.js";
import { reportUiError } from "../ui-log-report.js";

export function useFiles({
  // 环境与网络
  apiFetch, apiBase, running, isDesktop,
  deviceNick,                       // () => string
  sessionEpochOf,                   // () => number
  dirEpochOf,                       // () => number  共享目录代际(切目录作废在途)
  clearedTsOf,                      // () => number  清空消息水位(远端卡不得跨清空回插)
  // 数据真源(宿主所有, 本模块写入)
  allFiles, filesTruncated, remoteFiles, refreshing, fileShareRun,
  currentPage, totalPages, selected,
  loadMeta,                         // 对象 (filesSig 由本模块写)
  // 上传写侧(只读: 自传复核)
  uploads, uploadName,
  // UI 状态与行为
  atBottom, jumpCount,              // refs (本模块写)
  scrollChats, showToast, wsOpen,   // wsOpen: () => boolean
  shareTicketCache,                 // .reconcile(allFiles, nextFiles)
  REMOTE_CARDS_MAX,
  markPetNotify, petActivity, isQrPetWindow,
} = {}) {
  let loadingFiles = false;
  let filesThrottleTimer = null;
  let lastFilesLoadAt = 0;
  let filesRetryMs = 2000;   // 自愈重试间隔: 指数退避封顶 30s, 成功后复位
  let reloadQueued = false;   // 在途时又收到刷新请求(如删除后) → 本轮结束后补拉一次, 不丢弃
  let reloadQueuedManual = false;
  let knownFileNames = null;   // 上一次文件列表快照; null = 尚未建立基线
  const listGeneration = ref(0);
  let spinGeneration = 0;
  let activeRequest;
  let publishedScope;

  async function loadFiles(manual = false) {
    // 桌面服务已停止: 不再打已关闭的端口(审查 X2-17)
    if (isDesktop && (!running.value || !apiBase.value)) return;
    const dEpoch = dirEpochOf ? dirEpochOf() : 0;   // 目录代际快照: 切目录后旧响应直接丢弃
    if (loadingFiles) {
      reloadQueued = true;
      // 在途时点"刷新": 立即给转圈反馈, 补拉按 manual 处理(F3-6)
      if (manual) { reloadQueuedManual = true; refreshing.value = true; }
      return;
    }
    // 非手动刷新做 800ms 合并节流: 批量上传完成时每个文件都调 loadFiles + 服务端各广播
    // 一次 files:changed, 500 个文件即数百次串行全量拉取(每个在线设备都拉)
    if (!manual && Date.now() - lastFilesLoadAt < 800) {
      if (!filesThrottleTimer) {
        filesThrottleTimer = setTimeout(() => { filesThrottleTimer = null; loadFiles(false); }, 800);
      }
      return;
    }
    loadingFiles = true;
    lastFilesLoadAt = Date.now();
    const epoch = sessionEpochOf();   // 旧电脑的迟到响应不得写入新会话
    const base = apiBase.value;
    const generation = listGeneration.value;
    const current = () => generation === listGeneration.value && base === apiBase.value &&
      epoch === sessionEpochOf() && (!dirEpochOf || dirEpochOf() === dEpoch);
    const reqAt = Date.now();   // 列表请求发起时刻: 判定"删除"时排除请求后才完成的上传
    const spinStart = Date.now();
    const spin = manual ? ++spinGeneration : spinGeneration;
    if (manual) refreshing.value = true;
    // 超时保护: 与 loadChat 同款 —— 无 AbortController 时单个挂死请求会让 loadingFiles
    // 恒 true, 之后轮询/WS/删除补拉/手动刷新全部只排队不执行, 列表冻结到浏览器底层超时
    const ctl = new AbortController();
    activeRequest = ctl;
    const timer = setTimeout(() => ctl.abort(), 10000);
    try {
      // 昵称走 URL 参数: 避免 X-Nickname 自定义头触发 CORS 预检, 刷新只需一次往返
      const r = await apiFetch(base + API.files + "?nick=" + encodeURIComponent(deviceNick()), { signal: ctl.signal, isCurrent: current });
      if (!r.ok) { const err = new Error(`文件列表加载失败 (${r.status})`); err.status = r.status; throw err; }
      const d = await r.json();
      // 会话已切换: 迟到响应丢弃。收尾(清 timer/复位 refreshing/排队补拉)统一交给 finally,
      // 此处提前 return 曾跳过它们, 导致手动刷新转圈永久卡住。
      if (!current()) return;
      filesRetryMs = 2000;
      const run = typeof d.shareRun === "string" ? d.shareRun : "";
      const fileScope = { run, base, session: epoch, dir: dEpoch, generation };
      if (!sameFileScope(fileScope, publishedScope) || run !== fileShareRun.value) {
        knownFileNames = null;
        selected.value = new Set();
        loadMeta.filesSig = null;
        remoteFiles.value = [];
      }
      // 内容没变就不替换 files: 每 5s 轮询都换新数组会让抽屉(乃至整页模板)重渲染,
      // 打断输入框光标的绘制 —— 静默期应零重绘
      const nextFiles = (d.files || []).map(f => ({ ...f, fileScope }));
      const truncated = !!d.truncated;   // 服务端只返回前 FILES_LIST_MAX 条: 不能据此判定"已删除"
      const wasTruncated = filesTruncated.value;
      filesTruncated.value = truncated;
      const filesSig = JSON.stringify(nextFiles.map(f => [f.name, f.size, f.modified]));
      if (filesSig !== loadMeta.filesSig) {
        shareTicketCache.reconcile(allFiles.value, nextFiles);
        loadMeta.filesSig = filesSig;
        allFiles.value = nextFiles;
        // 不在列表签名变化时批量预取票据: 批量上传会每次换页签 10 张，
        // 60 张/分钟额度很快耗尽，分享/下载反而失败。预取改为用户意图触发。
      }
      // 远端文件 → 时间线(文件即消息): 只认上一次快照里没有、且不是本机上传的新文件;
      // 首次拉取只建基线, 否则打开页面时全部历史文件会刷成一串"新消息"
      const names = new Set(nextFiles.map(f => f.name));
      if (knownFileNames) {
        const selfNames = new Set(uploads.value
          .filter(u => sameFileScope(u.fileScope, fileScope) &&
            (u.status === "done" || u.status === "uploading" || u.status === "waiting"))
          .map(u => uploadName(u)).filter(Boolean));
        // 列表被截断(>5000 文件)时不能做"上一轮没有、这一轮有"的新增判定:
        // 旧文件进入返回窗口会被误报成新消息, 与下方删除判定保持同一 truncated 规则。
        // 截断→完整的第一份快照也不能做新增 diff: 旧文件只是之前没返回, 不是新文件。
        const added = (truncated || wasTruncated)
          ? []
          : nextFiles.filter(f => !knownFileNames.has(f.name) && !selfNames.has(f.name));
        if (added.length) {
          // 上传响应可能晚于 WS 广播: 同名自动改名的 final 名这时还没回写本机队列,
          // 1.5s 后按最新队列复核, 避免自己的文件在时间线里再出现一张"远端"卡片
          const clearedAtSchedule = clearedTsOf ? clearedTsOf() : 0;
          setTimeout(() => {
            if (!current() || fileShareRun.value !== run) return;
            // 调度后用户点了"清空消息": 旧文件不得以新 ts 重新插回(第三轮深检)
            if (clearedTsOf && clearedTsOf() !== clearedAtSchedule) return;
            const self = new Set(uploads.value.filter(u => sameFileScope(u.fileScope, fileScope)).map(uploadName));
            // 复核时以"当前列表"为准: 1.5s 内文件可能已被删除, 不能再补一张 404 卡片
            const listed = new Set(allFiles.value.map(f => f.name));
            const fresh = added.filter(f => !self.has(f.name) && listed.has(f.name));
            if (!fresh.length) return;
            const ts = Date.now() / 1000;
            remoteFiles.value = remoteFiles.value
              .concat(fresh.map(f => ({ ...f, key: "rf-" + f.name, ts })))
              .slice(-REMOTE_CARDS_MAX);
            // 文件消息也进"新消息"胶囊: 用户上翻时新文件不该被静默塞进列表
            if (!atBottom.value) jumpCount.value += fresh.length;
            else nextTick(scrollChats);
          }, 1500);
        }
        // 文件被删除: 对应卡片一并消失。列表被截断(>5000 个文件)时不能做
        // "上一轮有、这一轮没有"的判定 —— 未返回的既有文件会被误当成已删除。
        if (!truncated) {
          remoteFiles.value = remoteFiles.value.filter(c => names.has(c.name));
          // 其他设备删除本机上传的文件: 时间线里的上传卡片同样清掉。
          // 只认"上一轮列表里有、这一轮消失"的名字 —— 刚上传完成的文件上一轮还没进
          // 列表, 不能用"不在 names 就删"去判定, 否则会把在途完成的上传卡片误清。
          const vanished = new Set();
          for (const n of knownFileNames) if (!names.has(n)) vanished.add(n);
          if (vanished.size) {
            const keepUploads = uploads.value.filter(u => {
              if (!sameFileScope(u.fileScope, fileScope) || u.status !== "done" || !vanished.has(uploadName(u))) return true;
              return u.doneAt && u.doneAt >= reqAt;   // 本次拉取发起后才落盘: 列表可能还没看到
            });
            if (keepUploads.length !== uploads.value.length) uploads.value = keepUploads;
          }
        }
      }
      knownFileNames = names;
      // 断线补拉/轮询兜底：新增或同名更新提醒，纯删除不提醒；首拉仅建立基线。
      if (isQrPetWindow && petActivity.observeFiles(allFiles.value)) markPetNotify();
      // 列表缩水(删除本页等)后回收越界页码: 否则页码条无高亮、‹ 可点到更越界的页
      if (currentPage.value > totalPages.value) currentPage.value = totalPages.value;
      // 清理已不存在的选中项
      if (selected.value.size) {
        const names = new Set(allFiles.value.map(f => f.name));
        const keep = [...selected.value].filter(n => names.has(n));
        if (keep.length !== selected.value.size) selected.value = new Set(keep);
      }
      publishedScope = fileScope;
      fileShareRun.value = run;
    } catch (e) {
      if (!current()) return;
      console.error(e);
      if (!(e && e.status === 401)) reportUiError("files:列表加载", e);
      if (manual) showToast("文件列表加载失败，请检查电脑端服务", "error");
      // 401(配对框挂起)期间不再自愈重试: 持续无码请求会喂服务端失败计数(审查 P1)
      if (e && e.status === 401) return;   // loadingFiles 由 finally 统一复位
      // WS 在线时列表轮询被停掉，事件触发的失败必须自己补拉。指数退避封顶 30s。
      filesRetryMs = Math.min(filesRetryMs * 2, 30000);
      const wait = filesRetryMs;
      setTimeout(() => { if (current()) { if (wsOpen()) loadFiles(false); else filesRetryMs = 2000; } }, wait);
    } finally {
      clearTimeout(timer);
      // 只复位本代际的互斥位: 会话重置后新请求在途时, 旧请求收尾不得击穿并发闸
      if (!current()) return;
      activeRequest = undefined;
      loadingFiles = false;
      // 强制动画至少转一圈: 本地请求毫秒级完成, 否则"看起来没刷新"
      if (manual) {
        const wait = Math.max(0, REFRESH_SPIN_MS - (Date.now() - spinStart));
        setTimeout(() => {
          if (current() && spin === spinGeneration) refreshing.value = false;
        }, wait);
      }
      if (reloadQueued) {
        const manual = reloadQueuedManual;
        reloadQueued = false;
        reloadQueuedManual = false;
        loadFiles(manual);
      }
    }
  }

  // 会话重置钩子: 新老服务的文件名空间无关, 基线必须重建(否则首拉全部误报"新文件")
  function resetFileBaseline() { knownFileNames = null; }

  // 会话重置钩子: 在途互斥/节流定时器随旧会话一并作废(App.vue:313 悬空引用的根治)
  function resetFilesInflight() {
    ++listGeneration.value;
    activeRequest?.abort();
    activeRequest = undefined;
    fileShareRun.value = "";
    refreshing.value = false;
    lastFilesLoadAt = 0;
    filesRetryMs = 2000;
    loadingFiles = false;
    reloadQueued = false;
    reloadQueuedManual = false;
    if (filesThrottleTimer) { clearTimeout(filesThrottleTimer); filesThrottleTimer = null; }
  }

  return { loadFiles, resetFileBaseline, resetFilesInflight, listGeneration };
}
