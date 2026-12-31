// 上传队列写侧单源（B2 遗留迁移，2026-12-15）：uploads/并发闸/整文件直传 XHR 工作流/
// 401 暂停恢复/同名批次/幂等键/中断回执核对。读侧消费方（useFiles 自传复核、useWakeLock、
// mergeTimeline、模板）沿用 B1/B2 约定：uploads ref 归宿主（本模块）所有，以可写引用
// 注入读取方；跨域可写 ref（remoteFiles）与函数（loadFiles/checkDestination 等）反向注入。
import { computed, nextTick, ref } from "vue";
import { API } from "../config.js";
import { interruptUpload } from "../cancellation.js";
import { fileReceipt, uploadStatusReceipt } from "../peer-send.js";
import { sameFileScope, SHARE_RUN_HEADER, verifyReceiptRun } from "./fileScope.js";
import { reportUiError } from "../ui-log-report.js";

export function useUploads({
  // 环境与网络
  apiFetch, running,
  deviceNick,                       // () => string
  mySenderId,                       // ref<string>（useTransferHistory）
  accessPin,                        // ref<string>（请求头；401 时按旧码判断清除）
  fileScopeOf, verifiedScopeOf,
  serviceDownOf,                    // () => boolean（App.vue: 桌面看 running/网页看 offline）
  // 401 配对弹框联动
  needPin,                          // ref<boolean>
  dropAccessPin,                    // () => void（清本机缓存码；App.vue 域函数）
  // UI 与跨域联动
  showToast, diagTick, updateWakeLock,
  loadFiles,                        // 上传完成/中断确认后刷新列表
  remoteFiles,                      // ref<Array> 改名/复核后移除重复远端卡（可写注入）
  atBottom, jumpCount,              // refs（写）
  scrollChats,
  pinDestination, checkDestination, // retryUpload 的 "local" 路由校验
  routeCurrent,                     // (pin) => boolean 排队任务的路由绑定校验
  fmtSize,                          // 速度显示
} = {}) {
  /* ---------- 上传(单请求整文件直传 + 整目录) ---------- */
  const uploads = ref([]);
  let upSeq = 0;
  let lastSelfUploadAt = 0;   // 自己上传完成的 files:changed 不点亮“新文件”绿点
  const uploadPinPaused = ref(false);   // 401 后暂停上传队列, 配对成功后恢复
  const UPLOAD_CONCURRENCY = 3;
  let upActive = 0;
  const upQueue = new Map();
  const stopActive = new Map();
  const receiptChecks = new Map();
  let openBatch = null;       // 60s 内连续上传归入同一文件组
  let openBatchScope;
  let openBatchAt = 0;
  let openBatchSize = 0;
  function verifiedScope() {
    const scope = verifiedScopeOf();
    return !serviceDownOf() && scope?.run && sameFileScope(scope, fileScopeOf()) ? scope : null;
  }
  const scopeCurrent = scope => sameFileScope(scope, verifiedScope());

  /* 上传并发闸: 同时最多 UPLOAD_CONCURRENCY 个文件在传, 其余真正停在"等待中"。
     WebKit 每 host 仅 6 条 HTTP/1.1 连接, WS/轮询/下载要留预算 —— 一次选数百文件
     全并发时会把所有 XHR 压上 6 条连接(整文件版无看门狗, 不会像旧版那样集体误报
     "上传中断", 但手机端明显变慢且失败无掩护)。整文件版一个文件=一条连接,
     3 并发用掉一半预算; 纯内存排队, 完成即出队, 无任何持久状态 */
  function pumpUploadQueue() {
    // 401 后暂停队列: 继续跑只会把剩余文件逐个打成 error, 并反复清码/弹框。
    // 配对成功或关闭访问码后由调用方复位并重新泵送。
    if (uploadPinPaused.value || !verifiedScope()) return;
    while (upActive < UPLOAD_CONCURRENCY && upQueue.size) {
      const [id, fn] = upQueue.entries().next().value;
      upQueue.delete(id);
      upActive++;
      Promise.resolve()
        .then(fn)
        .catch((e) => { console.error("上传任务异常:", e); reportUiError("upload:任务异常", e); })
        .finally(() => { upActive--; pumpUploadQueue(); });
    }
  }

  /* 上传名: 文件夹拖入/选择时为相对路径(如 目录/子目录/文件名), 普通文件为原名 */
  function uploadRelName(file) { return file.__ccRelPath || file.webkitRelativePath || file.name; }

  /* 时间线卡片上限: 成功/失败/取消都走同一裁剪, 否则"一次选几百个文件且全部
     失败"会一直保留 File 句柄与 XHR, 移动端 WebView 内存持续增长。 */
  function trimUploads() {
    if (uploads.value.length <= 200) return;
    const finished = u => u.status === "done" || u.status === "error";
    const live = uploads.value.filter(u => !finished(u));
    const history = uploads.value.filter(finished);
    const keep = Math.max(0, 200 - live.length);
    const kept = keep > 0 ? history.slice(-keep) : [];
    history.slice(0, Math.max(0, history.length - keep))
      .forEach(u => { u.file = null; u.xhr = null; });
    uploads.value = [...live, ...kept];
  }

  function stableUploadId(file) {
    // 同一 File 对象在重试时复用同一幂等键; 服务端 /api/upload_status 据此判断
    // "上一次其实已成功、只是响应丢了", 避免同名文件被重新存成 xxx(1)。
    if (file && file.__ccUploadId) return file.__ccUploadId;
    let id = "u-" + Date.now().toString(36) + "-";
    try {
      if (window.crypto && typeof window.crypto.randomUUID === "function") id = window.crypto.randomUUID();
      else id += Math.random().toString(36).slice(2, 12);
    } catch (_) { id += Math.random().toString(36).slice(2, 12); }
    try {
      Object.defineProperty(file, "__ccUploadId", { value: id, configurable: true });
    } catch (_) { diagTick("app:catch", _); }
    return id;
  }

  function uploadFile(file, meta = {}) {
    // 单请求整文件直传(1.1.2 传输) + 保留功能: 同名自动改名、取消✕、锁屏防中断
    const id = "up-" + Date.now() + "-" + upSeq++;
    const name = uploadRelName(file);   // 文件夹入口保留: 相对路径经 X-Filename 下传
    uploads.value.push({
      id, name, size: file.size || 0, pct: 0, speed: "", status: "waiting",
      t0: meta.t0 || Date.now() / 1000,
      batch: meta.batch || ("b" + id),
      batchSize: meta.batchSize || 1,
      fileScope: meta.fileScope,
      file,   // 失败重试复用原 File 对象
      uploadId: meta.uploadId || stableUploadId(file),
    });   // waiting = 真实排队
    queueUpload(id, meta.fileScope, meta.pin);
    pumpUploadQueue();
  }

  function queueUpload(id, scope, pin) {
    const stat = () => uploads.value.find(u => u.id === id);
    upQueue.set(id, () => {
      const row = stat();
      if (row?.status !== "waiting" || !sameFileScope(row.fileScope, scope)) return;
      if (!scopeCurrent(scope)) return suspendUpload(row);
      if (uploadPinPaused.value) return queueUpload(id, scope, pin);
      if (!routeCurrent(pin)) {
        row.status = "error";
        return;
      }
      return startUpload(row.file, id, row.name, stat);
    });
  }

  /* 链体(可独立测试): 返回 Promise, 槽位在传输结束(成功/失败/取消)后经 resolve 释放 ——
     xhr.send() 立即返回, 绝不能在 send 时就放槽, 否则并发闸形同虚设 */
  function startUpload(file, id, name, stat) {
    return new Promise((resolve) => {
      const scope = stat()?.fileScope;
      const current = () => scopeCurrent(scope) && !!stat();
      if (!current()) return resolve();
      try {
        const xhr = new XMLHttpRequest();
        // 移动壳/浏览器端 XHR 不能带自定义鉴权头跨源时会触发预检, 但同源(网页端)与
        // 桌面壳回环均允许; 令牌走请求头, 不再拼进 URL
        xhr.open("POST", scope.base + API.upload, true);
        xhr.setRequestHeader(SHARE_RUN_HEADER, scope.run);
        const sentPin = accessPin.value;   // 本次请求实际携带的码: 迟到 401 不能清掉新码
        if (accessPin.value) { try { xhr.setRequestHeader("X-Access-Pin", accessPin.value); } catch (e) { diagTick("app:catch", e); } }
        xhr.setRequestHeader("X-Filename", encodeURIComponent(name));
        xhr.setRequestHeader("X-File-Size", String(file.size));
        const rowUid = stat()?.uploadId;
        if (rowUid) xhr.setRequestHeader("X-Upload-Id", rowUid);
        // 上传者昵称: 其他端的时间线文件卡片据此显示头像(服务端内存态, 重启后回落通用头像)
        xhr.setRequestHeader("X-Nickname", encodeURIComponent(deviceNick()));
        xhr.setRequestHeader("X-Sender-Id", mySenderId.value);
        xhr.setRequestHeader("Content-Type", "application/octet-stream");
        const t0 = Date.now();
        let lastTick = Date.now();
        // 无进展看门狗: 服务端 120s 空闲超时之前, 客户端先放弃(125s)。半开连接会让
        // XHR 既不 error 也不 load —— 没有它, 3 个悬挂连接会永久占满并发闸, 队列全部堵死
        let stallTimer = null;
        let finished = false;
        const finish = () => {
          if (finished) return;
          finished = true;
          stopActive.delete(id);
          if (stallTimer) clearInterval(stallTimer);
          resolve();
        };
        stopActive.set(id, () => {
          finish();
          try { xhr.abort(); } catch (_) {}
        });
        const recoverReceipt = () => {
          if (finished) return;
          const it = stat();
          if (it?.status !== "uploading") return finish();
          it.status = "unknown";
          it.message = "传输中断，接收结果待确认";
          it.xhr = null;
          stopActive.get(id)?.();
          if (current()) recheckUpload(it);
          else suspendUpload(it);
          updateWakeLock();
        };
        stallTimer = setInterval(() => {
          if (Date.now() - lastTick > 125000) recoverReceipt();
        }, 5000);
        xhr.upload.onprogress = (e) => {
          lastTick = Date.now();
          const it = stat(); if (finished || !current() || it?.status !== "uploading") return;
          if (e.lengthComputable) {
            const now = Date.now();
            const pct = Math.round((e.loaded / e.total) * 100);
            // 进度事件可达每秒数十次; 整个 App 是单组件, 每次都写响应式会拖慢输入/滚动
            if (pct < 100 && now - (it.uiAt || 0) < 125 && Math.abs(pct - (it.uiPct || 0)) < 3) return;
            it.uiAt = now; it.uiPct = pct;
            it.pct = pct;
            const sp = e.loaded / Math.max((now - t0) / 1000, 0.1);
            it.speed = fmtSize(sp) + "/s";
          }
        };
        xhr.onload = () => {
          if (finished || !current()) return finish();
          if (xhr.status === 0) return recoverReceipt();
          const it = stat();
          if (it?.status === "unknown" && xhr.status === 200) {
            try { confirmInterruptedUpload(it, fileReceipt(verifyReceiptRun(JSON.parse(xhr.responseText), scope), it.size)); }
            catch (_) { diagTick("app:catch", _); } // No valid receipt: keep the status lookup available.
          }
          if (it?.status !== "uploading") return finish();
          if (xhr.status === 200) {
            let receipt, finalRel;
            try {
              receipt = JSON.parse(xhr.responseText);
              finalRel = fileReceipt(verifyReceiptRun(receipt, scope), it.size);
            }
            catch (e) {
              it.status = "error";
              it.xhr = null;
              updateWakeLock();
              const reason = typeof receipt?.error === "string" && receipt.error
                ? receipt.error : "接收端未确认文件完整保存，请核对后重试";
              showToast("上传失败: " + name + " — " + reason, "error");
              trimUploads();
              return finish();
            }
            it.pct = 100; it.status = "done"; it.doneAt = Date.now();
            it.file = null; it.xhr = null;   // 完成卡片不再需要 Blob/句柄, 及时释放内存
            // 同名自动改名: 服务端把实际落盘名放 final 字段, 变了才提示"已存为"
            const base = name.split("/").pop();
            const finalBase = finalRel.split("/").pop();
            if (finalRel !== name) {
              // 保存**完整相对路径**: 文件夹上传触发改名时, 只存 basename 会让卡片
              // 的打开/分享/删除指向共享根目录下的另一个同名文件
              it.final = finalRel;
              // 服务端先广播再回响应: 弱网下可能已把改名后的文件当成"远端新增"加了卡片,
              // 响应落地后按 final 名移除, 避免时间线出现本机+远端重复卡
              remoteFiles.value = remoteFiles.value.filter((c) => c.name !== finalRel);
              if (finalBase !== base) showToast("目录里已有同名文件，已改存为 「" + finalBase + "」");
            }
            updateWakeLock();
            lastSelfUploadAt = Date.now();
            // 发送文件后立即定位到最新: 卡片先出现在时间线, 再补两次滚动覆盖渲染/布局变化
            atBottom.value = true;
            jumpCount.value = 0;
            const scrollCurrent = () => { if (current()) scrollChats(); };
            nextTick(scrollCurrent);
            setTimeout(scrollCurrent, 150);
            loadFiles();
            // 完成卡片留在时间线里（这是“文件即消息”的核心）；只裁剪过长的历史。
            trimUploads();
          } else {
            // 配对码是独立保留功能: 401/429 唤起弹框并清掉旧码(否则队列里每个文件
            // 都会继续带错码计数, 把本机 IP 越锁越死); 失败文案与 1.1.2 逐字一致。
            // 例外: 服务端上传并发闸门也返回 429, 不能把合法 PIN 当成错码清掉。
            // 与 apiFetch 统一: 429 是否"配对锁定"看服务端 JSON 的 pinRequired, 不靠响应文案(文案一改就误判成错码清掉正确 PIN)
            let xhrPinRequired = xhr.status === 401;
            if (xhr.status === 429) {
              try { const d = JSON.parse(xhr.responseText || "{}"); xhrPinRequired = d.pinRequired === true; } catch (_) { xhrPinRequired = true; }
            }
            const busy = xhr.status === 429 && !xhrPinRequired;
            // 与 apiFetch 的代际保护一致: 配对成功后, 旧的在途请求迟到 401
            // 不能把刚保存的新码清掉(否则立刻又弹配对框并自锁)
            if (xhrPinRequired && accessPin.value === sentPin) {
              dropAccessPin();
              needPin.value = true;
              uploadPinPaused.value = true;
            }
            it.status = "error";
            it.xhr = null;
            updateWakeLock();
            // 展示服务端真实原因(磁盘满/路径过长/文件名非法), 与直发路径一致(审查 X2-10)
            let serverMsg = "";
            try { const j = JSON.parse(xhr.responseText || "{}"); serverMsg = j.error || j.message || ""; } catch (_) { diagTick("app:catch", _); }
            showToast(busy ? "上传并发过多，请稍后重试"
              : "上传失败: " + name + (serverMsg ? " — " + serverMsg : ""), "error");
          }
          trimUploads();
          finish();
        };
        xhr.onerror = xhr.ontimeout = xhr.onabort = recoverReceipt;
        const row = stat();
        row.status = "uploading";
        row.xhr = xhr;          // 取消✕ 的中止句柄
        updateWakeLock();       // 上传开始 → 申请屏幕常亮/保活
        if (finished || !current()) {
          if (row.status === "uploading") {
            row.status = "waiting";
            suspendUpload(row);
            updateWakeLock();
          }
          return finish();
        }
        lastSelfUploadAt = Date.now();   // 服务端先广播后回响应: 开始即记, 抑制自己的绿点(F3-9)
        try { xhr.send(file); }
        catch (err) { diagTick("app:catch", err); recoverReceipt(); }
      } catch (e) {
        console.error("上传异常:", e);
        reportUiError("upload:请求异常", e);
        const it = stat(); if (it) it.status = "error";
        updateWakeLock();
        showToast("上传出错: " + (e && e.message ? e.message : "未知错误"), "error");
        resolve();
      }
    });
  }

  function cancelUpload(u) {
    if (!uploads.value.includes(u)) return;
    if (u.status === "suspended" || (u.status === "unknown" && u.file)) return removeUpload(u.id);
    if (!scopeCurrent(u.fileScope) || u.status === "done" || u.status === "unknown") return;
    if (u.xhr) {
      interruptUpload(u);
      recheckUpload(u);
    } else removeUpload(u.id);
    updateWakeLock();
  }

  function removeUpload(id) {
    upQueue.delete(id);
    stopReceiptCheck(uploads.value.find(u => u.id === id));
    uploads.value = uploads.value.filter(u => u.id !== id);
  }

  function stopReceiptCheck(u) {
    const ctl = receiptChecks.get(u?.id);
    if (!ctl) return;
    receiptChecks.delete(u.id);
    u.checking = false;
    ctl.abort();
  }

  function suspendUpload(u) {
    if (u.status === "suspended") return;
    const uncertain = u.status === "uploading" || receiptChecks.has(u.id);
    u.suspendedFrom = uncertain ? "unknown" : u.status;
    if (uncertain) u.message = "连接中断，接收结果待确认";
    u.status = "suspended";
    u.xhr = null;
    upQueue.delete(u.id);
    stopReceiptCheck(u);
    stopActive.get(u.id)?.();
  }

  function discardStaleUploads() {
    const scope = verifiedScope();
    let invalidated = false;
    const kept = uploads.value.filter(u => {
      if (u.status === "suspended" || sameFileScope(u.fileScope, scope)) return true;
      invalidated = true;
      // scope 为 null = 会话未核实(WS 瞬断/列表尚未发布): 只悬挂不丢弃 —— done 卡是
      // "文件即消息"的历史, resumeSuspendedUploads 会在 run 重新发布后按
      // suspendedFrom 恢复为 done; 只有核实过的新 scope 且确实不同(目录/重启切会话)
      // 才允许剪掉完成卡(2026-12-24 深检: 瞬断清历史卡回归)
      if (u.status === "done" && scope) return false;
      suspendUpload(u);
      return true;
    });
    if (!invalidated) return;
    if (kept.length !== uploads.value.length) uploads.value = kept;
    lastSelfUploadAt = 0;
    updateWakeLock();
  }

  function originalShareMatches(original, scope) {
    return !!original && !!scope.run && scope.run === original.run && scope.base === original.base &&
      scope.session === original.session && scope.dir === original.dir;
  }

  function resumeSuspendedUploads() {
    const scope = verifiedScope();
    if (!scope || uploadPinPaused.value || needPin.value) return;
    for (const u of uploads.value) {
      if (u.status !== "suspended" || !originalShareMatches(u.fileScope, scope)) continue;
      u.fileScope = { ...scope };
      u.status = u.suspendedFrom;
      delete u.suspendedFrom;
      if (u.status === "waiting") queueUpload(u.id, scope, pinDestination("local"));
      // Publication may have raced the disconnect. A negative lookup is not permission to resend.
      if (u.status === "unknown") recheckUpload(u);
    }
    pumpUploadQueue();
  }

  function confirmInterruptedUpload(u, name) {
    if (!scopeCurrent(u.fileScope) || !uploads.value.includes(u)) return;
    u.final = name;
    u.status = "done"; u.pct = 100; u.doneAt = Date.now();
    u.file = null;
    lastSelfUploadAt = u.doneAt;
    remoteFiles.value = remoteFiles.value.filter(c => c.name !== name);
    showToast(`接收端已确认收到「${name}」`);
    loadFiles();
    trimUploads();
  }

  function recheckUpload(u) { return checkUploadReceipt(u); }

  async function checkUploadReceipt(u, retryPin) {
    const scope = u.fileScope;
    const status = retryPin ? "error" : "unknown";
    if (receiptChecks.has(u.id) || needPin.value || uploadPinPaused.value ||
        !scopeCurrent(scope) || u.status !== status || !uploads.value.includes(u)) return;
    const ctl = new AbortController();
    receiptChecks.set(u.id, ctl);
    u.checking = true;
    const current = () => u.fileScope === scope && scopeCurrent(scope) &&
      receiptChecks.get(u.id) === ctl && u.status === status && uploads.value.includes(u);
    const canApply = () => current() && (!retryPin || checkDestination(retryPin));
    try {
      const r = await apiFetch(scope.base + API.uploadStatus(u.uploadId), {
        headers: { [SHARE_RUN_HEADER]: scope.run }, redirect: "error", signal: ctl.signal, isCurrent: current,
      }, retryPin ? 8000 : 4000);
      if (!r.ok) throw new Error(String(r.status));
      const d = await r.json();
      if (!canApply()) return;
      const finalName = uploadStatusReceipt(verifyReceiptRun(d, scope), u.size);
      if (finalName) confirmInterruptedUpload(u, finalName);
      else if (retryPin) {
        const f = u.file;
        const meta = { batch: u.batch, batchSize: u.batchSize, pin: retryPin, uploadId: u.uploadId, fileScope: scope };
        removeUpload(u.id);
        uploadFile(f, meta);
      } else u.message = "尚未查到完成回执，未重新发送";
    } catch {
      if (!canApply()) return;
      if (retryPin) showToast("无法核实上次上传，请在接收端检查文件后再试", "error");
      else u.message = "回执查询失败，未重新发送";
    } finally {
      // An older request may settle after a new generation has started its check.
      if (receiptChecks.get(u.id) === ctl) {
        receiptChecks.delete(u.id);
        u.checking = false;
      }
    }
  }

  function handleFiles(arr, pin) {
    const fileScope = verifiedScope();
    if (!fileScope) {
      // 服务未启动时不要把整批文件入队逐个失败: 一个提示, 不产生 N 个 toast/请求
      showToast(serviceDownOf() && !running.value ? "服务未启动，无法上传" : "共享会话尚未确认，无法上传，请稍后重试", "error");
      return;
    }
    const now = Date.now();
    // 同一批选择 / 拖入 / 粘贴共享一个 batch；60s 内的连续上传继续归入同一批。
    // 总数 >3 时时间线合并成一张文件组卡，避免连续小批上传刷屏。
    let batch, batchSize;
    if (openBatch && sameFileScope(openBatchScope, fileScope) && now - openBatchAt < 60000) {
      batch = openBatch;
      openBatchSize += arr.length;
      batchSize = openBatchSize;
      for (const u of uploads.value) if (u.batch === batch) u.batchSize = batchSize;
    } else {
      batch = "b" + now + "-" + (upSeq++);
      openBatch = batch;
      openBatchScope = fileScope;
      openBatchSize = arr.length;
      batchSize = openBatchSize;
    }
    openBatchAt = now;
    const t0 = now / 1000;
    for (const f of arr) uploadFile(f, { batch, batchSize, t0, pin, fileScope });
  }

  function retryUpload(u) {
    if (!u.file || !u.uploadId || u.status !== "error" || !scopeCurrent(u.fileScope)) return;
    const pin = pinDestination("local");
    if (checkDestination(pin)) return checkUploadReceipt(u, pin);
  }

  /* ---------- 时间线/模板消费的纯视图函数 ---------- */
  function uploadName(u) { return u.final || u.name; }
  function uploadDisplayName(u) { return uploadName(u).split("/").pop(); }
  function uploadStatusText(u) {
    if (u.status === "suspended") {
      const scope = verifiedScope();
      const replaced = scope && !originalShareMatches(u.fileScope, scope);
      return replaced ? "原共享会话已更换，上传未继续" : "上传已暂停，等待确认原共享会话";
    }
    if (u.status === "waiting") return "等待中";
    if (u.status === "unknown") return u.checking ? "正在核对接收结果…" : u.message;
    if (u.status === "uploading") return `${u.pct}%${u.speed ? " · " + u.speed : ""}`;
    if (u.status === "done") return u.final ? `已存为 ${uploadDisplayName(u)}` : "已上传";
    return "上传失败";
  }

  const uploadCount = computed(() => uploads.value.filter(u => u.status === "waiting" || u.status === "uploading").length);
  const uploadAvgPct = computed(() => {
    const active = uploads.value.filter(u => u.status === "waiting" || u.status === "uploading");
    if (!active.length) return 0;
    return Math.round(active.reduce((s, u) => s + (u.pct || 0), 0) / active.length);
  });

  // 供 wsBus files:changed 判定"自己刚上传不点亮绿点"(裸 let 经 getter 暴露)
  function lastSelfUploadAtOf() { return lastSelfUploadAt; }

  return {
    uploads, uploadPinPaused, uploadCount, uploadAvgPct,
    stableUploadId,
    uploadRelName, uploadName, uploadDisplayName, uploadStatusText,
    pumpUploadQueue, handleFiles, cancelUpload, retryUpload, recheckUpload, discardStaleUploads, resumeSuspendedUploads,
    lastSelfUploadAtOf,
  };
}
