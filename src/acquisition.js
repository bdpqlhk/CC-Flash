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
  async function walk(entry, prefix, depth) {
    if (depth > 8) throw new Error("目录超过 8 层限制");
    const path = prefix + entry.name;
    if (entry.isFile) {
      const file = await new Promise((resolve, reject) => entry.file(resolve, reject));
      if (!file) throw new Error("文件无法读取");
      if (prefix) Object.defineProperty(file, "webkitRelativePath", { value: path });
      out.push(file);
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      for (;;) {
        const batch = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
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
