// 文案集中表(i18n 起步, 2026-12-04 审计 P3-5):
// 高频 toast/错误提示在此集中定义, 带插值的用函数; 长尾文案后续迁移。
// 注意: 这里只放"纯文案", 不放任何逻辑; key 按域分组便于将来接翻译表。
export const S = {
  /* ---- 分享 / 复制 ---- */
  shareCopied: (name) => `分享链接已复制：${name}`,
  linkCopied: "链接已复制，发给同一局域网的小伙伴即可打开",
  copiedToClipboard: "已复制到剪贴板，可在访达/资源管理器中粘贴",
  copyFailed: "复制失败",
  addrNotReady: "地址还没同步好，稍等两秒再复制",
  serviceStoppedShare: "服务已停止，无法分享",
  lanOnlyShare: "当前为仅本机模式，请重启本机服务",

  /* ---- 文件 下载 / 预览 ---- */
  downloadTicketFail: "下载凭证生成失败，请重试",
  previewTicketFail: "生成预览链接失败，请下载后查看",
  androidPdfHint: "Android 浏览器请下载后查看 PDF",

  /* ---- 附近设备 ---- */
  devicesFound: (n) => `已发现 ${n} 台设备`,
  noDevicesYet: "暂未发现其他设备，保持本页会自动刷新",
  unreachableToast: (nick) =>
    `${nick} 可被发现但无法连接（对方防火墙 / 安全模式 / 单向网络过滤），请到「故障诊断」查看详情`,

  /* ---- 状态 ---- */
  ipChanged: (ip) => `本机 IP 已变为 ${ip}，手机请改用新地址访问`,
};
