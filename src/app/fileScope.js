export function sameFileScope(a, b) {
  return !!a && !!b && a.run === b.run && a.base === b.base &&
    a.session === b.session && a.dir === b.dir && a.generation === b.generation;
}

export const SHARE_RUN_HEADER = "X-CC-Share-Run";

export function withShareRun(url, scope) {
  // Media elements, native downloads and system browsers can't attach headers.
  return url && scope?.run
    ? `${url}${url.includes("?") ? "&" : "?"}shareRun=${encodeURIComponent(scope.run)}`
    : url;
}

export function verifyReceiptRun(receipt, scope) {
  if (scope?.run && receipt?.shareRun !== scope.run) {
    throw new Error("接收端未确认原共享会话");
  }
  return receipt;
}

export function withFileAsset(asset, isCurrent, action) {
  const scope = asset?.fileScope;
  const current = () => isCurrent(scope);
  if (asset?.name && current()) return action(asset.name, current, scope);
}
