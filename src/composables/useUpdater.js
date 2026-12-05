// 版本更新 composable(2026-12-04, 审查 P1-2): 从 App.vue 抽出的自包含状态机。
// 依赖全部经参数注入(fetch/invoke/toast/open), 不依赖组件作用域。

import { ref } from "vue";
import { fetchLatestRelease, isNewer } from "../update.js";
import { LS, RELEASES_PAGE, APP_VERSION_FALLBACK } from "../config.js";

export function useUpdater({ appVersion, showToast, openExternal, isRealDesktop }) {
  const showUpdate = ref(false);
  const updateInfo = ref(null);   // { latest, notes, url }
  const checkingUpdate = ref(false);

  function markChecked() {
    try { localStorage.setItem(LS.updateCheck, String(Date.now())); } catch (e) { /* 隐私模式 */ }
  }
  function lastCheckedAt() {
    try { return Number(localStorage.getItem(LS.updateCheck)) || 0; } catch (e) { return 0; }
  }
  function curVersion() { return appVersion.value || APP_VERSION_FALLBACK; }

  async function checkUpdate(manual = false) {
    if (!isRealDesktop) {
      if (manual) {
        showToast("正在打开下载页，请选择对应安装包");
        openExternal(RELEASES_PAGE, true);
      }
      return;
    }
    if (checkingUpdate.value) return;
    checkingUpdate.value = true;
    const rel = await fetchLatestRelease(true);
    checkingUpdate.value = false;
    if (!rel) {
      if (manual) showToast("检查更新失败，需要能访问 GitHub，请稍后再试", "error");
      return;
    }
    markChecked();
    if (!isNewer(rel.latest, curVersion())) {
      if (manual) showToast(`当前已是最新版本 v${curVersion()}`);
      return;
    }
    updateInfo.value = rel;
    showUpdate.value = true;
  }

  function goDownload() {
    const url = updateInfo.value?.url || RELEASES_PAGE;
    openExternal(url, true);
    showUpdate.value = false;
  }

  return { showUpdate, updateInfo, checkingUpdate, checkUpdate, goDownload, markChecked, lastCheckedAt, curVersion };
}
