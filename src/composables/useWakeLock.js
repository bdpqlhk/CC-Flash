// 屏幕常亮 composable: 有上传进行中时申请 Wake Lock; HTTP 非安全上下文(手机浏览器)
// 退化为 2px 静音视频通路保活(iOS 锁屏不冻结上传)。
// 依赖经参数注入(uploads), 不依赖组件作用域。

export function useWakeLock({ uploads, diagTick }) {
  /* 唤醒锁: 有上传进行中时申请屏幕常亮 —— iOS 锁屏/切后台会冻结上传连接(失败主因) */
  let wakeLock = null;
  /* iOS 屏幕保活(视频通路): Wake Lock API 在 HTTP 非安全上下文不存在(手机浏览器恰好是),
     改用 2px 静音内联视频循环播放 —— 媒体播放通路不受 HTTP 限制, 可阻止 iOS 锁屏熄屏 */
  let keepAliveVideo = null, keepAliveStream = null;
  function setScreenKeepAlive(on) {
    if (on) {
      if (!keepAliveVideo) {
        // **先在局部变量上构造, 全部成功才落全局**: captureStream 在微信 WebView/
        // 部分 iOS 上会抛错, 半初始化对象一旦占了全局槽, 后续 `!keepAliveVideo`
        // 永假 → 整个会话保活静默失效
        try {
          const v = document.createElement("video");
          v.muted = true;
          v.setAttribute("playsinline", "");
          v.loop = true;
          const c = document.createElement("canvas");
          c.width = c.height = 2;
          c.getContext("2d").fillRect(0, 0, 2, 2);
          const s = c.captureStream(2);
          v.srcObject = s;
          v.style.cssText = "position:fixed;left:-20px;top:-20px;width:2px;height:2px;opacity:0.01;pointer-events:none";
          document.body.appendChild(v);
          keepAliveVideo = v;
          keepAliveStream = s;
        } catch (e) {
          keepAliveVideo = null;
          keepAliveStream = null;
          return;   // 创建失败: 保持 null, 下次调用重试
        }
      }
      try { keepAliveVideo.play().catch(() => {}); } catch (e) { diagTick("app:catch", e); }
    } else if (keepAliveVideo) {
      try { keepAliveVideo.pause(); } catch (e) { diagTick("app:catch", e); }
    }
  }
  let wakeLockPending = null;
  async function updateWakeLock() {
    const want = uploads.value.some(u => u.status === "uploading" || u.status === "waiting");
    setScreenKeepAlive(want);
    try {
      if (!want) {
        // 在途请求先等它落地再释放: 否则 request 迟到把 wakeLock 重新点亮
        if (wakeLockPending) {
          const s = await wakeLockPending.catch(() => null);
          try { if (s) await s.release(); } catch (e) { diagTick("app:catch", e); }
          wakeLockPending = null;
          wakeLock = null;
          return;
        }
        if (wakeLock) {
          try { await wakeLock.release(); } catch (e) { diagTick("app:catch", e); }
          wakeLock = null;
        }
        return;
      }
      // 同一时刻只允许一个 request: 多文件并发启动时不会创建多个 sentinel
      if (wakeLock || wakeLockPending || !navigator.wakeLock) return;
      wakeLockPending = navigator.wakeLock
        .request("screen")
        .then((s) => {
          wakeLock = s;
          s.addEventListener("release", () => { if (wakeLock === s) wakeLock = null; });
          return s;
        })
        .catch(() => null)
        .finally(() => { wakeLockPending = null; });
    } catch (e) { diagTick("app:catch", e); }
  }
  /** 卸载/HMR 时全量回收: 2px 保活视频节点移除 + 轨道停止 + 唤醒锁释放 */
  function disposeKeepAlive() {
    setScreenKeepAlive(false);
    if (keepAliveVideo) {
      try { keepAliveVideo.remove(); } catch (e) { diagTick("app:catch", e); }
      keepAliveVideo = null;
    }
    if (keepAliveStream) {
      try { keepAliveStream.getTracks().forEach((t) => t.stop()); } catch (e) { diagTick("app:catch", e); }
      keepAliveStream = null;
    }
    if (wakeLock) {
      try { wakeLock.release().catch(() => {}); } catch (e) { diagTick("app:catch", e); }
      wakeLock = null;
    }
  }
  return { updateWakeLock, setScreenKeepAlive, disposeKeepAlive };
}
