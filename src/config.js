/* ============================================================
 * 前端可调参数集中管理
 * 标注 [同步: config.rs xxx] 的项与 src-tauri/src/config.rs 成对存在, 改一处需同步另一处
 * ============================================================ */

/* ---------- 轮询与时序(毫秒) ---------- */
/* POLL_* 仅是启动兜底值: /api(info|control/status) 携带服务端下发值(config.rs 为唯一事实), 到达后覆盖 */
export const POLL_STATUS_MS = 2500;       // 状态轮询; 失联判定 ≈ OFFLINE_FAILS × 此值
export const OFFLINE_FAILS = 2;           // 连续失败这么多次判定与服务失联(纯前端行为, 不下发)
export const POLL_CHAT_MS = 3000;         // 聊天轮询
export const POLL_FILES_MS = 5000;        // 文件列表自动同步
export const POLL_LOGS_MS = 2000;         // 桌面端服务日志
// 设备状态判定: 对方每 3s 宣告一次, 但 macOS/路由器可能偶发丢 1~2 包;
// 6s 判定会把正常设备频繁打成"离线", 12s 仍显著小于后端 30s TTL。
export const PEER_ONLINE_GRACE_SECS = 12;
export const CONTROL_RETRY_TIMES = 10;    // 桌面窗口就绪竞态: invoke 失败重试次数
export const CONTROL_RETRY_MS = 500;
export const TOAST_MS = 2400;             // 提示停留时长
export const COPIED_RESET_MS = 1500;      // "已复制"图标复位
export const UPLOAD_DONE_KEEP_MS = 1000;  // 上传完成条目残留时长
export const BLOB_REVOKE_MS = 60_000;    // 下载 blob: URL 回收延时(10s 会截断慢网在途下载, iOS Safari 尤甚)
export const REFRESH_SPIN_MS = 600;       // 手动刷新最短旋转时长(本地请求太快, 不兜底动画会一闪而过)

/* ---------- 列表 / 传输 ---------- */
export const PAGE_SIZE = 10;                    // 文件分页大小
/* 上传 = 单请求整文件直传(回归 1.1.2 语义): 整文件就是"最大的分片", 无分片/账本/
   断点状态, 因此没有可调的分片常数。服务端 /api/upload_progress、/api/upload_cancel
   仅保留用于 v1.1.5-1.1.7 旧版 .ccpart 断点的查询与清理(常量在 config.rs UPLOAD_PART_*);
   历史并行分片参数(UPLOAD_CELL/UPLOAD_WORKERS/UPLOAD_STALL_MS 等)已随上传链回滚删除 */
export const WS_HB_TIMEOUT_MS = 45000;          // WS 心跳超时(服务端 15s 一发; 超时未收到消息→强制重连)
export const WS_WATCHDOG_MS = 10000;            // WS 看门狗巡检间隔

/* ---------- 界面 ---------- */
export const NARROW_MAX_PX = 980;   // 手机窄屏断点
export const NICK_MAX = 20;         // 启动兜底; /api/info 下发 nickMax 覆盖(config.rs NICK_MAX_CHARS)
export const MSG_MAX = 200000;      // 启动兜底; /api/info 下发 msgMax 覆盖(config.rs MSG_MAX_CHARS)

/* ---------- 服务 ---------- */
export const DEFAULT_PORT = 1688;   // [同步: config.rs DEFAULT_PORT]

/* ---------- API 路径 ---------- */
/* 相对路径(整目录上传会产生子目录)按段编码: 保留真实 "/", 服务端为通配路由 */
const encPath = (name) => String(name).split("/").map(encodeURIComponent).join("/");
export const API = {
  files: "/api/files",
  download: (name) => `/api/download/${encPath(name)}`,
  upload: "/api/upload",
  uploadProgress: (name, id) =>
    `/api/upload_progress?name=${encodeURIComponent(name)}&id=${encodeURIComponent(id || "")}`,
  uploadCancel: (id, name) =>
    `/api/upload_cancel?id=${encodeURIComponent(id)}&name=${encodeURIComponent(name)}`,
  uploadStatus: (id) => `/api/upload_status?id=${encodeURIComponent(id)}`,
  del: (name) => `/api/delete-bound/${encPath(name)}`,
  ocrBaidu: "/api/ocr/baidu",
  chat: "/api/chat",
  chatDelete: (id) => `/api/chat/${encodeURIComponent(id)}`,
  clipboard: "/api/clipboard",
  info: "/api/info",
  logs: "/api/control/logs",
  logsClear: "/api/control/logs/clear",
  uiLog: "/api/ui-log",
  ws: "/ws",
};

/* ---------- localStorage 键 ---------- */
// 偏好迁移管线(P2-17, FE 侧): 旧前缀 lft-* → 统一 wft-*, 首次加载时迁移一次。
// 迁移表是唯一出处; 新增改名只需在 LS_MIGRATIONS 加一行。
const LS_MIGRATIONS = [["lft-nick", "wft-nick"], ["lft-nick-auto", "wft-nick-auto"]];
try {
  for (const [oldKey, newKey] of LS_MIGRATIONS) {
    const oldV = localStorage.getItem(oldKey);
    if (oldV !== null && localStorage.getItem(newKey) === null) {
      localStorage.setItem(newKey, oldV);
    }
    localStorage.removeItem(oldKey);
  }
} catch (e) { /* localStorage 不可用(隐私模式): 运行时降级, 不阻塞启动 */ }

export const LS = { theme: "wft-theme", mode: "wft-mode", nick: "wft-nick", nickAuto: "wft-nick-auto", updateCheck: "wft-update-check", pin: "wft-access-pin", chatDel: "wft-chat-del" };

/* ---------- 展示 ---------- */
export const IMG_EXTS = ["jpg", "jpeg", "png", "gif", "svg", "webp", "bmp", "ico", "avif"];
export const ICON_MAP = {
  jpg: "IMG", jpeg: "IMG", png: "IMG", gif: "IMG", webp: "IMG", bmp: "IMG", svg: "IMG", ico: "IMG", avif: "IMG",
  pdf: "PDF", doc: "DOC", docx: "DOC", xls: "XLS", xlsx: "XLS", ppt: "PPT", pptx: "PPT",
  exe: "EXE", msi: "MSI", dmg: "DMG", apk: "APK", mp4: "VID", mov: "VID", avi: "VID", mkv: "VID", webm: "VID",
  mp3: "AUD", wav: "AUD", flac: "AUD", aac: "AUD", ogg: "AUD", zip: "ZIP", rar: "RAR", "7z": "7Z", tar: "TAR", gz: "GZ",
  py: "PY", js: "JS", ts: "TS", java: "JV", go: "GO", rs: "RS", c: "C", cpp: "CPP", html: "HTM", css: "CSS",
  json: "JSN", xml: "XML", md: "MD", sql: "SQL", txt: "TXT", csv: "CSV", psd: "PSD", ai: "AI", sketch: "SK", fig: "FIG",
};
export const AVATAR_POOL = [
  "😀","😄","😁","🤠","😎","🤓","🥳","😴","🙃","😇","🦊","🐻","🐼","🐨","🐯","🦁","🐮","🐷","🐸","🐵","🐧","🦉","🦄","🐙",
];

/* ---------- 默认昵称 ---------- */
export const DEFAULT_NICK = "匿名用户";   // 启动兜底; /api/info 下发 defaultNick 覆盖(config.rs DEFAULT_NICK)

/* ---------- 页脚 ---------- */
export const FOOTER_TEXT = "Copyright © 2026-Present 李航坤. Licensed under the MIT License.";

/* ---------- 主题迁移(v1.1.6: 皮肤 9 套精简为 6 套) ---------- */
/* main.js(挂载前预上色)与 App.vue(选择器高亮)都要用 —— 求值顺序是 App.vue 先于
   main.js 本体, 两端各自应用才能保证首启高亮与视觉一致 */
export const THEME_MIGRATE = {
  aurora: "default", mist: "rose", eye: "mint",
  wechat: "default", graphite: "rose",   // v1.2.2 精简配色: 微信绿→深空蓝, 石墨灰→石墨玫瑰
};

/* ---------- 版本更新(桌面端, GitHub Releases) ---------- */
export const GITHUB_REPO = "bdpqlhk/CC-Flash";   // 发布仓库(owner/name)
// 用列表而不是 /latest: 缺签名 Secrets 时 Release 会被标为 prerelease,
// /latest 不返回预发布版, 更新检查会永远收不到新版本。
export const RELEASES_API = `https://api.github.com/repos/${GITHUB_REPO}/releases?per_page=10`;
export const RELEASES_PAGE = `https://github.com/${GITHUB_REPO}/releases`;

/* ---------- 官网 ---------- */
export const OFFICIAL_SITE_URL = "https://ccflashv5.github.io/";

/* ---------- 问题反馈(第三方收集表单) ---------- */
/* 第三方收集表单(问卷星); 以后换表单只改这一行。 */
export const FEEDBACK_URL = "https://v.wjx.cn/vm/eBZmaIy.aspx";
export const APP_VERSION_FALLBACK = "1.3.3";     // [同步: Cargo.toml version, release.sh 发版时自动改] 仅在服务端版本号未到达时展示
export const UPDATE_CHECK_DELAY_MS = 3000;               // 启动后延迟再静默检查(等 appVersion 到位)
export const UPDATE_CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;   // 静默检查频控: 24h 一次
export const UPDATE_CHECK_TIMEOUT_MS = 8000;             // 请求超时; 任何失败一律静默

/* ---------- 发现协议版本(与 config.rs PROTO_VERSION 对应, 审计 P2-5) ---------- */
/* /api/receiver-check 返回对端 v; 对端比本端新时前端提示先升级。 */
export const PROTO_VERSION = 1;

// 主题初始决策(P2-10): 挂载前预上色与 App.vue 初始化共用同一份规则 ——
// 迁移(THEME_MIGRATE) + 信号台一次性迁移 + 默认值, 单一出处。
export function decideInitialTheme(stored) {
  let t = stored || "signal";
  if (t && THEME_MIGRATE[t]) {
    t = THEME_MIGRATE[t];
  }
  return t;
}
