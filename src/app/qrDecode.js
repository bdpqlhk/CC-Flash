// 图片二维码识别(jsQR, MIT): 从图片 Blob 提取二维码内容。
// 仅桌面端与手机 App 的"识别图中二维码"菜单使用; jsQR 走动态 import 按需加载
// (~148KB 不进主包, 浏览器端与从不识别的会话零加载)。
// 解码失败/非图片一律 resolve(null), 不抛错 —— 菜单项的显隐由调用方根据结果决定。

/** 图片文件名判别(扩展名白名单; 二维码识别只对位图类尝试, SVG/HEIC 不在列) */
export function isImageFileName(name) {
  return /\.(png|jpe?g|webp|gif|bmp)$/i.test(String(name || ""));
}

/** 从图片 Blob 解码二维码; 超大图先等比缩到 maxDim 再解(解码耗时与像素数线性相关) */
let _jsqr = null;
/** jsQR 惰性单例: 首次调用时动态加载, 后续复用(摄像头扫码循环频繁调用不走重复 import) */
async function _loadJsQR() {
  if (!_jsqr) _jsqr = (await import("jsqr")).default;
  return _jsqr;
}

/** 从 canvas 2d context 的当前帧解码二维码(摄像头扫码热路径) */
export async function decodeFrame(ctx, width, height) {
  const jsQR = await _loadJsQR();
  const frame = ctx.getImageData(0, 0, width, height);
  // attemptBoth: 深色主题/屏幕翻拍的二维码常是反色(浅码元深底), 默认 dontInvert 必挂
  const code = jsQR(frame.data, frame.width, frame.height, { inversionAttempts: "attemptBoth" });
  return code && code.data ? code.data : null;
}

/** 在已绘制的 canvas 上做二维码识别(拍照识别 + OCR 降级链路共用):
 *  原尺寸 → 缩小 75% → 50% 三档逐次尝试, 全部双极性(正/反色)。命中即返回。 */
export async function decodeQrFromCanvas(cv) {
  const jsQR = await _loadJsQR();
  const ctx = cv.getContext("2d", { willReadFrequently: true });
  let w = cv.width;
  let h = cv.height;
  for (let i = 0; i < 3; i++) {
    const frame = ctx.getImageData(0, 0, w, h);
    const code = jsQR(frame.data, frame.width, frame.height, { inversionAttempts: "attemptBoth" });
    if (code && code.data) return code.data;
    if (w <= 720) break;
    const w2 = Math.max(720, Math.round(w * 0.75));
    const h2 = Math.max(1, Math.round(h * (w2 / w)));
    // 画布自绘会读到清空后的位图, 必须经临时画布快照
    const tmp = document.createElement("canvas");
    tmp.width = w;
    tmp.height = h;
    tmp.getContext("2d").drawImage(cv, 0, 0);
    cv.width = w2;
    cv.height = h2;
    ctx.drawImage(tmp, 0, 0, w2, h2);
    w = w2;
    h = h2;
  }
  return null;
}

export async function decodeQrFromBlob(blob, maxDim = 1200) {
  if (!blob || typeof document === "undefined") return null;
  const url = URL.createObjectURL(blob);
  const img = new Image();
  const cleanup = () => URL.revokeObjectURL(url);
  try {
    const jsQR = (await import("jsqr")).default;
    await new Promise((resolve, reject) => {
      img.onload = () => resolve();
      img.onerror = () => reject(new Error("image load failed"));
      img.src = url;
    });
    // 尺度阶梯 + 双极性: 手机拍照两类必挂场景 —— ①码占画面比例小(需更高分辨率)
    // ②反色(深色主题/屏幕翻拍, 浅码元深底)。逐档重试命中即返回, 同尺寸去重跳过。
    const natural = Math.max(img.naturalWidth, img.naturalHeight, 1);
    const cv = document.createElement("canvas");
    const ctx = cv.getContext("2d", { willReadFrequently: true });
    let prevW = 0;
    let prevH = 0;
    for (const dim of [maxDim, Math.min(1800, maxDim * 1.5), 800]) {
      const scale = Math.min(1, dim / natural);
      const w = Math.max(1, Math.round(img.naturalWidth * scale));
      const h = Math.max(1, Math.round(img.naturalHeight * scale));
      if (w === prevW && h === prevH) continue;
      prevW = w;
      prevH = h;
      cv.width = w;
      cv.height = h;
      ctx.drawImage(img, 0, 0, w, h);
      const frame = ctx.getImageData(0, 0, w, h);
      const code = jsQR(frame.data, frame.width, frame.height, { inversionAttempts: "attemptBoth" });
      if (code && code.data) return code.data;
    }
    return null;
  } catch (_) {
    return null;
  } finally {
    cleanup();
  }
}
