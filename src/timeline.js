// 时间线合并(2026-12-04, 审查 P2-4): 从 App.vue 抽出的纯函数 —— 数据源全部
// 经参数注入, 可脱离组件单测; 合并规则与组件内逐行等价。
// 规则速查:
// - chatMsgs 早于 clearedTs 的跳过(清空水位)。
// - fileEvents 同名只留最新一条; 已被本机上传卡(done/uploading/waiting)展示的跳过。
// - remoteFiles 与持久化事件同名时不重复出卡(事件优先)。
// - uploads 按 batch 分组: >3 个文件合成组卡, 其余单卡; 清空水位前的完成/失败卡跳过。
// 输出按 ts 升序排序。

export function uploadName(u) {
  return u.final || u.name;
}

export function mergeTimeline({
  chatMsgs = [],
  clearedTs = 0,
  chatHtml,
  fileEvents = [],
  uploads = [],
  remoteFiles = [],
  pendingPeerOutcomes = [],
  directReceipts = [],
}) {
  const items = [];
  for (const m of chatMsgs) {
    if (m.timestamp <= clearedTs) continue;
    items.push({ kind: "msg", key: "m" + m.id, ts: m.timestamp, msg: m, html: chatHtml(m) });
  }
  // 文件投递事件(持久化): 同名只留最新一条; 本机在途/完成的上传卡已展示的跳过。
  const eventByName = new Map();
  for (const f of fileEvents) {
    if (f.timestamp <= clearedTs) continue;
    const cur = eventByName.get(f.name);
    if (!cur || (f.timestamp || 0) >= (cur.timestamp || 0)) eventByName.set(f.name, f);
  }
  // 只有完成/在途的本机上传才参与远端卡片去重: 失败/取消行不能永久屏蔽
  // 同名文件由另一台设备成功上传后出现的时间线卡片。
  const localUploadNames = new Set(
    uploads
      .filter((u) => u.status === "done" || u.status === "uploading" || u.status === "waiting")
      .map((u) => uploadName(u))
      .filter(Boolean)
  );
  for (const f of eventByName.values()) {
    if (localUploadNames.has(f.name)) continue;
    items.push({
      kind: "remote",
      key: "fe-" + f.name,
      ts: f.timestamp || 0,
      r: { name: f.name, size: f.size, modified: f.timestamp, uploader: f.uploader || "", sender_id: f.sender_id, ts: f.timestamp || 0, fileScope: f.fileScope },
    });
  }
  for (const r of remoteFiles) {
    if (eventByName.has(r.name)) continue;   // 已有持久化事件, 不再重复一张临时卡
    items.push({ kind: "remote", key: r.key, ts: r.ts, r });
  }
  const groups = new Map();
  for (const u of uploads) {
    // 与消息/文件事件同一水位: 清空之前就结束的本机上传卡不再展示,
    // 否则"清空消息"后完成/失败卡仍留在时间线(审查 F2-6)。
    // 在途(waiting/uploading)不受清空影响, 让用户看到进行中的传输。
    const finished = u.status === "done" || u.status === "error";
    // 用完成时间(缺省回落 t0): 清空前开始、清空后才完成的上传卡应保留,
    // 否则卡片和同名 fileEvents 双双被过滤, 文件从时间线消失(第三轮 P2)
    if (finished && ((u.doneAt ? u.doneAt / 1000 : u.t0) || 0) <= clearedTs) continue;
    if ((u.batchSize || 1) > 3) {
      let g = groups.get(u.batch);
      if (!g) {
        g = { kind: "group", key: "g" + u.batch, batch: u.batch, ts: u.t0 || 0, items: [] };
        groups.set(u.batch, g);
      }
      g.items.push(u);
      g.ts = Math.min(g.ts, u.t0 || 0);
    } else {
      items.push({ kind: "file", key: "u" + u.id, ts: u.t0 || 0, u });
    }
  }
  for (const g of groups.values()) {
    g.items.sort((a, b) => (a.t0 || 0) - (b.t0 || 0));
    items.push(g);
  }
  for (const outcome of pendingPeerOutcomes) {
    items.push({ kind: "peerOutcome", key: "po" + outcome.id, ts: outcome.ts, outcome });
  }
  for (const r of directReceipts) {
    items.push({ kind: "receipt", key: "r" + r.id, ts: r.ts, r });
  }
  items.sort((a, b) => (a.ts || 0) - (b.ts || 0));
  return items;
}
