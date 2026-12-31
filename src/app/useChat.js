// 聊天写侧单源: 消息装载(loadChat)、清空显示(clearChatDisplay)与聊天事件的注册。
// 读侧(未读水位/追平)见 useSeenWatermark.js; 时间线纯函数见 useMarkdown/timeline。
// 跨域约定: fileEvents/directReceipts/pendingPeerOutcomes/remoteFiles/timelineStart
// 属其他域, 清空显示时需要联动清零, 故以可写 ref 注入; loadMeta 的 chat* 字段由本模块写,
// 对象本体与 loadMetaReset 归 App.vue; sessionEpoch/断网恢复标志是 App.vue 的可变 let,
// 经 getter 对注入(闭包捕获绑定本身, 运行期才解引用, 无 TDZ 问题)。
import { nextTick } from "vue";
import { API } from "../config.js";
import { sameFileScope } from "./fileScope.js";
import { reportUiError } from "../ui-log-report.js";

export function useChat({
  // 数据真源(App.vue 所有, 本模块写入)
  chatMsgs,                         // ref<Array> 消息列表
  clearedTs,                        // ref<number> 清空显示水位
  clearedId,                        // ref<number> 清空显示水位: 服务端 id 口径(时钟回拨免疫)
  // 环境与网络
  apiFetch, apiBase, running, isDesktop, isQrPetWindow,
  deviceNick,                       // () => string
  sessionEpochOf,                   // () => number (会话代次, 旧迟到响应丢弃)
  recoveredOfflineOf, clearRecoveredOffline,   // 断网恢复标志的读/清
  // 跨域可写状态
  fileEvents, fileScopeOf,           // 文件投递事件与发起请求时的文件作用域
  directReceipts, pendingPeerOutcomes, remoteFiles,   // refs 清空联动
  timelineStart,                    // ref 分页偏移
  loadMeta,                         // 对象 (chatSig/chatLastSig/chatFilesSig/chatInit 由本模块写)
  // 已读水位群(useSeenWatermark 返回值)
  seenWatermark,
  // UI 状态与行为
  atBottom, jumpCount,              // refs (本模块写)
  scrollChats, showToast, wsOpen,   // wsOpen: () => boolean
  markPetNotify, petActivity,
  chatHtmlCache,                    // Map (useMarkdown)
  wsBus,
} = {}) {
  let loadingChat = false;
  let reloadChatQueued = false;
  let chatRetryMs = 2000;   // 自愈重试间隔: 指数退避封顶 30s, 成功后复位

  /* 清空显示: 仅清本窗口(与 PyQt 镜像清空语义一致); 新消息到达后恢复显示(只显示新消息) */
  function clearChatDisplay() {
    // 水位取最后一条可见消息的时间戳而非条数: 条数 ≤200 恒成立, "length > 水位条数" 永假 → 满 200 条时
    // 点清空后本机永久空白; 时间戳在服务端重启(消息清零)后依然单调可比。
    // 已处于清空态(可见列表为空)时不得把水位覆盖成 0, 否则重复点清空丢水位、历史整段回归
    // 文件投递事件也参与水位: 否则清空显示后文件卡片仍留在时间线
    const lastChat = chatMsgs.value.length ? chatMsgs.value[chatMsgs.value.length - 1].timestamp : 0;
    const lastFile = fileEvents.value.reduce((mx, f) => Math.max(mx, f.timestamp || 0), 0);
    clearedTs.value = Math.max(clearedTs.value, lastChat, lastFile);
    const lastChatId = chatMsgs.value.length ? chatMsgs.value[chatMsgs.value.length - 1].id : 0;
    clearedId.value = Math.max(clearedId.value, lastChatId);
    // 必须立即清显示列表: WS 在线时 loadChat 只由"新消息事件"触发, 安静的聊天室里
    // 清空后 loadChat 永远不来, 只设标记会表现为"点了清空没反应"(轮询时代的回归)
    chatMsgs.value = [];
    directReceipts.value = [];
    pendingPeerOutcomes.value = [];
    remoteFiles.value = [];
    // 列表已空: 分页偏移与"新消息"胶囊一并归零, 否则空列表仍显示"加载更早"
    timelineStart.value = 0;
    jumpCount.value = 0;
    showToast("已清空数据（不影响其他设备与服务端记录）");
  }

  async function loadChat() {
    // 桌面服务已停止: 不再打已关闭的端口(审查 X2-17)
    if (isDesktop && (!running.value || !apiBase.value)) return;
    // 在途互斥 + 补拉(与 loadFiles 对齐): 刷屏时每个 chat:new 都触发全量拉取,
    // 后发先至的旧响应会覆盖新数据 → 消息回闪
    if (loadingChat) { reloadChatQueued = true; return; }
    loadingChat = true;
    const epoch = sessionEpochOf();
    const fileScope = fileScopeOf();
    // 超时保护: 无 AbortController 时单个挂死请求会让 loadingChat 恒 true,
    // 互斥把影响面从"单次"放大为"聊天停更直至浏览器默认超时(~5min)"
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 10000);
    try {
      const r = await apiFetch(apiBase.value + API.chat + "?nick=" + encodeURIComponent(deviceNick()), { signal: ctl.signal });
      if (!r.ok) { const err = new Error(`消息加载失败 (${r.status})`); err.status = r.status; throw err; }
      chatRetryMs = 2000;   // 成功即复位
      // 超时必须覆盖响应体读取: 半开 Wi-Fi 下 r.json() 会挂到浏览器底层超时,
      // 期间 loadingChat 恒 true, WS 触发的补拉全部只排队不执行(聊天停更)。
      const d = await r.json();
      if (epoch !== sessionEpochOf()) {
        // 迟到响应不复位互斥闸(新代际已在途时不得击穿, 第三轮终局 P3);
        // 复位由新代际的 resetSessionState → resetChatInflight 兜底
        if (reloadChatQueued) { reloadChatQueued = false; loadChat(); }
        return;
      }
      const msgs = d.messages || [];
      // 水位过滤是"已清空历史不再复现"的唯一保证: 旧实现用 chatCleared 布尔开关, 新消息一到
      // 开关即解除, 全量 msgs 覆盖显示 → 之前清掉的历史整段回来。过滤后新消息正常出现,
      // 水位之下(已清空)的永远不再进入本窗口; clearedTs 初始为 0, 未清空时全员放行
      // 内容没变就不替换数组: 轮询/WS 重复拉取同一批消息时,
      // 旧实现每次都重建 list → 整条时间线重渲染, 输入时光标被反复打断。
      // 签名必须覆盖完整 id 列表: 只比"条数+末条 id"时, 服务端删除末条后
      // 新消息复用同一 id, "删除+新增"在一次拉取内完成会被误判为没变化。
      let prevLastId = chatMsgs.value.length ? chatMsgs.value[chatMsgs.value.length - 1].id : 0;
      const visible = msgs.filter(
        (m) => m.id > clearedId.value || m.timestamp > clearedTs.value,
      );
      // 签名包含引用状态: 服务端删除原消息后会清空引用，只比 id 会让本地
      // 消息对象保持旧 quote，引用原文永远不消失。
      const sig = visible
        .map((m) => `${m.id}${m.quote ? "q" + m.quote.id : "-"}`)
        .join(",") + "|" + clearedTs.value;
      if (sig !== loadMeta.chatSig) {
        loadMeta.chatSig = sig;
        chatMsgs.value = visible;
      }
      // 文件投递事件(持久化): 内容不变就不替换数组, 避免 3s 轮询反复重渲染时间线
      if (sameFileScope(fileScope, fileScopeOf())) {
        const files = Array.isArray(d.files) ? d.files : [];
        const filesSig = JSON.stringify([fileScope, files.map(f => [f.name, f.timestamp, f.size])]);
        if (filesSig !== loadMeta.chatFilesSig) {
          loadMeta.chatFilesSig = filesSig;
          fileEvents.value = files.map(f => ({ ...f, fileScope }));
        }
      }
      const firstLoad = !loadMeta.chatInit;
      // 服务端聊天 id 回退(历史文件丢失/崩溃丢未落盘尾部): 已读水位还是旧高值时,
      // 新消息 id 全部小于 seenChatId, 未读角标会永久失效 —— 检测到回退即清零,
      // 并把 fresh 计数基线一并归零, 交由下方 firstLoad/atBottom 分支重算
      if (!firstLoad && msgs.length && msgs[msgs.length - 1].id < seenWatermark.seenChatId.value) {
        seenWatermark.resetSeen();
        prevLastId = 0;
      }
      if (isQrPetWindow && petActivity.observeMessages(msgs)) markPetNotify();
      // 首次拉取把已有历史视为已读: 后台自启/刚打开页面时不应顶着 99+ 未读
      // 断网恢复必须在 firstLoad 之前消费: 恢复首拉的 _init=false 同时满足 firstLoad,
      // 旧顺序会先走 markChatSeen 并把恢复标志留到下一次, 下一次无条件 setSeenToLatest
      // 会把恢复后新到的消息也标已读。
      if (recoveredOfflineOf()) {
        clearRecoveredOffline();
        seenWatermark.setSeenToLatest();
      } else if (firstLoad) {
        seenWatermark.markChatSeen();   // 被设备/文件页或弹层遮住时不算已读
      } else if (atBottom.value) {
        seenWatermark.markChatSeen();
      } else {
        // 用户上翻看历史: 新消息不能被静默标已读, 计入胶囊与未读角标
        const fresh = msgs.filter((m) => m.id > prevLastId).length;
        if (fresh > 0) jumpCount.value += fresh;
      }
      // 滚动判据用"最后一条消息 id"而非条数: 服务端封顶 200 条后条数恒定,
      // 旧判据 (msgs.length !== old) 永假 —— 聊天满 200 条后新消息不再自动滚到底
      const lastSig = msgs.length ? msgs[msgs.length - 1].id : 0;
      if (lastSig !== loadMeta.chatLastSig) {
        loadMeta.chatLastSig = lastSig;
        // 用户上翻看历史时不能被强制拽到底: 只有贴底或首拉才跟随;
        // 未读胶囊已在上面按实际新增条数累加, 这里不再重复计数
        if (firstLoad || atBottom.value) nextTick(scrollChats);
      } else if (!loadMeta.chatInit) {
        nextTick(scrollChats);
      }
      loadMeta.chatInit = true;
    } catch (e) {
      console.error(e);
      if (!(e && e.status === 401)) reportUiError("chat:加载", e);
      // 401(配对框挂起)期间不再自愈重试: 持续无码请求会喂服务端失败计数,
      // 把本机 IP 推进退避锁定(与其他 needPin 短路口径一致, 2026-12-07 审查 P1)
      if (e && e.status === 401) { if (epoch === sessionEpochOf()) { loadingChat = false; reloadChatQueued = false; } return; }
      // WS 在线时轮询已停：一次事件触发的加载失败不能永久留下旧时间线。
      chatRetryMs = Math.min(chatRetryMs * 2, 30000);
      const wait = chatRetryMs;
      // setTimeout(0) 延后递归: 同步递归会把递归调用刚置位的 loadingChat 被外层收尾覆盖
      setTimeout(() => { if (wsOpen()) loadChat(); else chatRetryMs = 2000; }, wait);
    }
    finally { clearTimeout(timer); }
    if (epoch === sessionEpochOf()) loadingChat = false;   // 代际比较: 旧请求收尾不得清新请求的互斥位
    if (reloadChatQueued) { reloadChatQueued = false; setTimeout(() => loadChat(), 0); }
  }

  // 聊天推送事件的注册随写侧走: chat:new/chat:changed 是纯聊天域, 新聊天事件在此 on 一行
  wsBus.on("chat:new", () => {
    markPetNotify();
    loadChat();
  });
  wsBus.on("chat:changed", () => {
    // 删除消息: 只重拉, 不点新消息提醒。引用快照会被服务端清空，
    // 必须同时清 HTML 缓存，否则旧气泡仍带着被删原文。
    chatHtmlCache.clear();
    loadChat();
  });

  // 会话重置钩子: 重连/换端口时清在途互斥(在途补拉随旧会话一并作废)
  function resetChatInflight() { loadingChat = false; reloadChatQueued = false; }

  return { chatMsgs, clearedTs, clearedId, loadChat, clearChatDisplay, resetChatInflight };
}
