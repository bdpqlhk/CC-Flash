// 组件手动按需下载(2026-12-24, 用户选定"功能触发+确认框"口径):
// 引擎能力包 / Android ADB / 鸿蒙 HDC / 鸿蒙投屏 / iPhone 无线投屏 不再自动下载。
// 点功能入口被缺组件拦下时, 由功能触发确认框列出该功能缺的组, 勾选下载后自动续做;
// 下载进度经全局 component://progress 汇点 toast 呈现。
import { ref } from "vue";
import {
  ensureComponentProgressListener,
  resetComponentProgress,
} from "./useComponentProgress.js";

export function useComponents({ invoke } = {}) {
  const downloading = ref({}); // 组 id -> true(下载中)

  // 查询某功能缺失的组件组(后端单源: 功能 → 依赖组映射)
  async function featureRequirements(feature) {
    const d = await invoke("phone_mirror_feature_components_cmd", { feature });
    if (!d?.ok) throw new Error(d?.error || "组件需求查询失败");
    return d;
  }

  async function download(id) {
    if (downloading.value[id]) return;
    downloading.value = { ...downloading.value, [id]: true };
    ensureComponentProgressListener();
    try {
      const d = await invoke("phone_mirror_component_download_cmd", { id });
      if (!d?.ok) throw new Error(d?.error || "组件下载失败");
    } finally {
      downloading.value = { ...downloading.value, [id]: false };
      resetComponentProgress();
    }
  }

  // 顺序下载若干组
  async function downloadGroups(ids) {
    for (const id of ids) await download(id);
  }

  return { downloading, download, featureRequirements, downloadGroups };
}
