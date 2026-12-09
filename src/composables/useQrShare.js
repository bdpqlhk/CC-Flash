// 连接二维码 composable: 地址二维码单一数据源(watch [shareUrl, running] 驱动),
// 三处展示(服务中心/弹窗/介绍页)共用一份; 复制地址与"已复制"反馈。
// 依赖经参数注入(服务状态 refs/复制/Toast), 不依赖组件作用域。

import { ref, computed, watch } from "vue";
import { S } from "../strings.js";
import { COPIED_RESET_MS } from "../config.js";

export function useQrShare({
  showToast, copyText, serviceDown, running, lanActive, lanIp, port, loadQrLib, renderBrandedQr,
}) {
  /* IPv6 字面量在 URL 中必须加方括号: http://[fd00::1]:1688 */
  function formatHost(h) {
    const s = String(h || "");
    if (!s.includes(":")) return s;
    if (s.startsWith("[")) return s;
    // IPv6 link-local 的 zone(%en0)在 URL 中必须写成 %25en0, 否则浏览器不认。
    return `[${s.replace(/%25/gi, "%").replace(/%/g, "%25")}]`;
  }
  const shareUrl = computed(() => `http://${formatHost(lanIp.value)}:${port.value}`);
  // 单一数据源: watch [shareUrl, running] 驱动生成, 三处展示(服务中心/弹窗/介绍页)共用一份
  const qrData = ref("");
  const qrShow = ref(false);
  // 地址(ip:端口)或运行状态一变就重生成二维码(覆盖 IP 变化/端口顺延/手动改端口/启停全场景);
  // 停服清空避免残留旧码; await 结果落地前校验地址未再变, 丢弃乱序的过期结果
  async function syncQr() {
    // 安全模式(仅 127.0.0.1)下二维码指向局域网 IP 但没人能打开, 不生成误导性二维码
    if (!running.value || !lanActive.value || lanIp.value === "--") { qrData.value = ""; return; }
    const url = shareUrl.value;
    // 地址已变: 先清旧码, 否则刷新轮询的 !qrData 兜底条件永远不触发, 旧码会一直展示
    if (qrData.value) qrData.value = "";
    try {
      const lib = await loadQrLib();
      const data = await renderBrandedQr(lib, url);
      if (shareUrl.value === url && running.value && lanActive.value) qrData.value = data;
    } catch (e) { /* 失败保持空码: 下次 watch/refreshStatus 会重试 */ }
  }
  watch([shareUrl, running, lanActive], syncQr);

  const copied = ref(false);
  function copyUrl() {
    if (serviceDown()) { showToast("服务未启动", "error"); return; }
    // 安全模式只监听回环: 复制出的局域网 IP 别人打不开
    if (!lanActive.value) {
      showToast("当前为仅本机模式，请重启电脑端服务", "error");
      return;
    }
    // 浏览器首刷前 lanIp 还是占位 "--": 此刻复制出来的是 http://--:port 无效地址
    // (shareFile 对此有回落保护, copyUrl 之前漏了)
    if (lanIp.value === "--") { showToast(S.addrNotReady, "error"); return; }
    const text = shareUrl.value;
    copyText(text, S.linkCopied);
    copied.value = true;
    setTimeout(() => { copied.value = false; }, COPIED_RESET_MS);
  }
  return { formatHost, shareUrl, qrData, qrShow, syncQr, copied, copyUrl };
}
