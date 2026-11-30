export function interruptUpload(row) {
  const xhr = row.xhr;
  row.status = "unknown";
  row.message = "传输已中止，接收结果待确认";
  row.file = null;
  row.xhr = null;
  try { xhr?.abort(); } catch (_) {}
}

// A negative lookup is only a snapshot: publication can race the abort, and
// the receiver's completion ledger can expire. Only a validated receipt wins.
export async function checkCancellation(row, lookup, current, confirmed) {
  if (row.checking || !current()) return;
  row.checking = true;
  try {
    const name = await lookup();
    if (!current()) return;
    if (name) confirmed(name);
    else row.message = "尚未查到完成回执，未重新发送";
  } catch {
    if (current()) row.message = "回执查询失败，未重新发送";
  } finally {
    row.checking = false;
  }
}
