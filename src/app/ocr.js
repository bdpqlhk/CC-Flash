// 扫码入口的文字识别(OCR)降级: tesseract.js(wasm) 全本地资产。
// worker/core/语言包全部由本机服务提供(public/tesseract 与 public/tessdata),
// 局域网离线可用; 语言包首次加载后由 tesseract 内置 IndexedDB 缓存。
// 中英混合(chi_sim+eng, LSTM int 模型); 识别在 Worker 线程跑, 不阻塞 UI。
// 按需加载: tesseract.js 走动态 import(独立 chunk), wasm/语言包只在首次 OCR 时下载。

import { diagTick } from "../diag.js";

// 拼绝对路径(不要用全局斜杠折叠: 会把 origin 的 "https://" 压成 "https:/", 资产 URL 全废)
const BASE = import.meta.env.BASE_URL || "/";
const ABS = (p) => {
  const base = BASE.endsWith("/") ? BASE : `${BASE}/`;
  return `${location.origin}${base}${p}`;
};

let _workerPromise = null;

export function ocrSupported() {
  return typeof Worker !== "undefined" && typeof WebAssembly !== "undefined";
}

function getWorker() {
  if (!_workerPromise) {
    _workerPromise = (async () => {
      const { createWorker } = await import("tesseract.js");
      // chi_sim+eng: 中英混合识别; oem=1(LSTM_ONLY) → 加载 lstm 核心
      return createWorker("chi_sim+eng", 1, {
        workerPath: ABS("tesseract/worker.min.js"),
        corePath: ABS("tesseract/core"),
        langPath: ABS("tessdata"),
        logger: () => {},      // 进度静默: 识别时长由调用方 toast 提示
        errorHandler: (e) => diagTick("app:ocr", e),   // 引擎/语言包失败不再无声吞掉
      });
    })();
    _workerPromise.catch(() => { _workerPromise = null; });   // 失败后允许下次重建重试
  }
  return _workerPromise;
}

/** 识别 canvas 中的文字; 返回去除行尾空白的文本, 失败/空返回 "" */
export async function recognizeCanvas(canvas) {
  let worker = null;
  try {
    worker = await getWorker();
    const { data } = await worker.recognize(canvas);
    return (data.text || "").replace(/[ \t]+\n/g, "\n").trim();
  } catch (e) {
    // 识别期失败(worker 崩溃/OOM/语言包损坏)必须销毁重建 —— 单例只重建创建失败,
    // 不重建识别失败的话坏 worker 会被永久复用, 本会话 OCR 全废(2026-12-07 审查 P2)
    try { worker && (await worker.terminate()); } catch (_) { /* 尽力清理 */ }
    _workerPromise = null;
    return "";
  }
}
