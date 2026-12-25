// 旧版引擎(≤1.3.3, Gitee 组件仓库现存包)的报错串是英文协议码; 新引擎已直出中文。
// 这层映射让"已安装的旧引擎"也能显示中文可操作文案 —— 引擎包随下次发版重建后,
// 新文案与此映射语义一致(直出中文 = 映射原样返回, 无副作用), 可长期保留。
const ENGINE_ERROR_MAP = {
  "invalid-json": "控制指令无法解析，请重新开始投屏",
  "version-mismatch": "投屏引擎协议版本不匹配，请升级应用到最新版",
  "session-already-init": "视频会话已初始化，请重启投屏",
  "frame-channel-forbidden": "画面通道鉴权失败，请重新开始投屏",
  "frame-channel-timeout": "画面通道连接超时，请重新开始投屏",
  "frame-channel-closed": "画面通道已断开，请重新开始投屏",
  "frame-token-invalid": "画面通道鉴权失败，请重新开始投屏",
};

export function translateEngineMessage(message) {
  if (typeof message !== "string") return message;
  return ENGINE_ERROR_MAP[message] || message;
}
