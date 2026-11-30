// Each entry belongs to one observed version of a file. Dropping the entry
// also detaches pending requests: they cannot overwrite or unlock its successor.
export function createShareTicketCache(issue, ttl = 9 * 60 * 1000, now = Date.now) {
  const entries = new Map();
  function entry(name) {
    if (!entries.has(name)) entries.set(name, {});
    return entries.get(name);
  }
  function fresh(e) { return e?.ticket && now() - e.at < ttl; }
  return {
    reconcile(previous, next) {
      if (!entries.size) return;
      const before = new Map(previous.map(f => [f.name, f]));
      const after = new Map(next.map(f => [f.name, f]));
      for (const name of entries.keys()) {
        const a = before.get(name), b = after.get(name);
        if (!!a !== !!b || a?.size !== b?.size || a?.modified !== b?.modified) entries.delete(name);
      }
    },
    clear() { entries.clear(); },
    take(name) {
      const e = entries.get(name);
      if (!e) return null;
      const ticket = fresh(e) ? e.ticket : null;
      e.ticket = null;
      return ticket;
    },
    async issueCurrent(name) {
      const e = entry(name);
      const ticket = await issue(name);
      return entries.get(name) === e ? ticket : null;
    },
    async prefetch(name) {
      const e = entry(name);
      if (fresh(e) || e.pending) return;
      e.pending = true;
      try {
        const ticket = await issue(name);
        if (ticket && entries.get(name) === e) {
          e.ticket = ticket;
          e.at = now();
        }
      } finally {
        e.pending = false;
      }
    },
  };
}
