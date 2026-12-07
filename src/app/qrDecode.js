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
  const code = jsQR(frame.data, frame.width, frame.height);
  return code && code.data ? code.data : null;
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
    const scale = Math.min(1, maxDim / Math.max(img.naturalWidth, img.naturalHeight, 1));
    const w = Math.max(1, Math.round(img.naturalWidth * scale));
    const h = Math.max(1, Math.round(img.naturalHeight * scale));
    const cv = document.createElement("canvas");
    cv.width = w;
    cv.height = h;
    const ctx = cv.getContext("2d", { willReadFrequently: true });
    ctx.drawImage(img, 0, 0, w, h);
    const frame = ctx.getImageData(0, 0, w, h);
    const code = jsQR(frame.data, frame.width, frame.height);
    return code && code.data ? code.data : null;
  } catch (_) {
    return null;
  } finally {
    cleanup();
  }
}
