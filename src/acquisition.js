// Snapshot all items synchronously: browsers protect DataTransfer after the event returns.
export async function collectDroppedFiles(dt) {
  const entries = [];
  const out = [];
  for (const item of Array.from(dt?.items || [])) {
    if (item.kind !== "file") continue;
    const entry = item.webkitGetAsEntry?.();
    if (entry) entries.push(entry);
    else {
      const file = item.getAsFile?.();
      if (!file) throw new Error("无法读取拖入的文件");
      out.push(file);
    }
  }
  if (!entries.length && !out.length) return Array.from(dt?.files || []);
  // entry.file/readEntries 的回调按规范必然触发, 但个别内核对"拖入瞬间源文件
  // 被删/权限变化"的条目两者都不调 —— 没有超时兜底的话 collecting 闸永久卡死,
  // 之后所有拖入/粘贴都被"正在读取上一批文件"拒绝, 只能刷新页面(深检 P2-6)。
  function entryCallback(promise) {
    let timer;
    return Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("文件读取超时")), 10_000);
      }),
    ]).finally(() => clearTimeout(timer));
  }
  async function walk(entry, prefix, depth) {
    if (depth > 8) throw new Error("目录超过 8 层限制");
    const path = prefix + entry.name;
    if (entry.isFile) {
      const file = await entryCallback(new Promise((resolve, reject) => entry.file(resolve, reject)));
      if (!file) throw new Error("文件无法读取");
      if (prefix) {
        // WKWebView 对 File 实例重定义 webkitRelativePath 会抛
        // "Attempted to assign to readonly property"(整次拖入直接失败):
        // 失败时退回扩展属性, 由 uploadRelName() 统一读取。
        try { Object.defineProperty(file, "webkitRelativePath", { value: path }); }
        catch (_) { try { file.__ccRelPath = path; } catch (e2) { /* 只读宿主对象: 丢弃目录前缀 */ } }
      }
      if (out.length >= 2000) throw new Error("单批最多 2000 个文件，请分批拖入");
      out.push(file);
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      for (;;) {
        const batch = await entryCallback(new Promise((resolve, reject) => reader.readEntries(resolve, reject)));
        if (!batch.length) break;
        for (const child of batch) await walk(child, path + "/", depth + 1);
      }
    } else throw new Error("无法读取目录条目");
  }
  for (const entry of entries) await walk(entry, "", 1);
  return out;
}

export function endpointKey(p) {
  return JSON.stringify([p.id, p.ip, Number(p.port)]);
}

// 附近设备列表顺序: 收藏置顶 → 在线优先 → 昵称/ID 稳定排序。
// 绝不能按 last_seen / online 时间戳排序: 心跳每 3-5s 刷新一次 last_seen,
// 各设备回包先后不同, 每次轮询都会得到不同的 relative order, 列表肉眼可见地跳。
const peerNameCollator = new Intl.Collator("zh-Hans-CN", { numeric: true, sensitivity: "base" });
export function sortPeersForDisplay(list, favIds) {
  const favRank = p => (favIds && favIds.has(p.id) ? 0 : 1);
  const liveRank = p => (p.online === false ? 1 : 0);   // away 排在线之后, 但状态内不再抖动
  const nameOf = p => p.nickname || "未命名设备";
  return [...(list || [])].sort((a, b) =>
    favRank(a) - favRank(b) ||
    liveRank(a) - liveRank(b) ||
    peerNameCollator.compare(nameOf(a), nameOf(b)) ||
    String(a.id).localeCompare(String(b.id)) ||
    endpointKey(a).localeCompare(endpointKey(b))
  );
}

// A queued send is bound to the route, not to the page that accepted it.
export function sameRoute(pin, now) {
  return !!pin?.available && now.available && pin.epoch === now.epoch &&
    pin.base === now.base && pin.room === now.room && pin.revision === now.revision;
}

export function acquisitionViewCurrent(pin, view, revision) {
  return pin.viewRevision === revision && (pin.kind === "dialog" || view === "transfer");
}

export function pinnedPeerAvailable(p, selected, available) {
  return selected.some(t => endpointKey(t) === endpointKey(p)) && available(p);
}
