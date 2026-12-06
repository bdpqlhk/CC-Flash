// 视图路由 composable: 集中管理主视图、手机四标签和切换时的覆盖层联动。
// 依赖全部由参数注入, 不直接读取 App.vue 的组件状态。
import { computed, nextTick, ref, watch } from "vue";

export function useViewRouter({
  initialView, modules, isQrPetWindow, mobileShell,
  isNarrowOf, fileSheetOpen, plusOpen, moreOpen, mobileFileSelect, fileDot, deviceInlineOpen,
  markChatSeen, scrollChats, autoGrowInput, prefetchPageTickets, diagTick,
}) {
  const view = ref(modules.resolve(initialView));
  const viewTitle = computed(() => modules.title(view.value, modules.title("transfer")));
  const mobileTabbed = computed(() => mobileShell);

  function narrow() {
    return isNarrowOf ? isNarrowOf() : null;
  }

  function setView(input) {
    const next = modules.resolve(input);
    view.value = next;
    if (!isQrPetWindow) {
      try { localStorage.setItem("wft-mobile-view", next); } catch (e) { diagTick("app:catch", e); }
    }
    moreOpen.value = false;
    plusOpen.value = false;
    if (next === "transfer") {
      markChatSeen();
      // v-if 重建 textarea 后按草稿重新量高, 保留多行输入高度
      nextTick(() => { scrollChats(); autoGrowInput(); });
    } else if (narrow()?.value || mobileTabbed.value) {
      fileSheetOpen.value = false;
      deviceInlineOpen.value = false;
    }
  }

  const mobileTab = computed(() => {
    if (!mobileTabbed.value) return "send";
    if (view.value === "settings") return "config";
    if (deviceInlineOpen.value) return "devices";
    if (fileSheetOpen.value) return "files";
    return "send";
  });

  function setMobileTab(tab) {
    if (!mobileTabbed.value) return;
    plusOpen.value = false;
    moreOpen.value = false;
    if (tab !== "files") mobileFileSelect.value = false;
    if (tab === "files") fileDot.value = false;
    if (tab === "config") {
      deviceInlineOpen.value = false;
      fileSheetOpen.value = false;
      setView("settings");
      return;
    }
    // 先落覆盖层状态再 setView("transfer"), 避免设备/文件页打开瞬间把新消息误标已读
    deviceInlineOpen.value = tab === "devices";
    fileSheetOpen.value = tab === "files";
    setView("transfer");
    if (tab === "files") nextTick(() => prefetchPageTickets());
  }

  watch(view, (next) => {
    nextTick(() => {
      if (next === "transfer") autoGrowInput();
    });
  });

  return { view, viewTitle, mobileTabbed, mobileTab, setView, setMobileTab };
}
