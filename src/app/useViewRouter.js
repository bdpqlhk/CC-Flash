// 视图路由 composable: 集中管理主视图、手机四标签和切换时的覆盖层联动。
// 依赖全部由参数注入, 不直接读取 App.vue 的组件状态。
import { computed, nextTick, ref, watch } from "vue";

export function useViewRouter({
  initialView, modules, isQrPetWindow, mobileShell,
  isNarrowOf, fileSheetOpen, plusOpen, moreOpen, mobileFileSelect, fileDot, deviceInlineOpen,
  markChatSeen, scrollChats, autoGrowInput, prefetchPageTickets, diagTick, onLeaveComposer,
}) {
  const view = ref(modules.resolve(initialView));
  const viewTitle = computed(() => modules.title(view.value, modules.title("transfer")));
  const mobileTabbed = computed(() => mobileShell);

  function narrow() {
    return isNarrowOf ? isNarrowOf() : null;
  }

  function setView(input) {
    const next = modules.resolve(input);
    // 离开输入框所在视图(transfer)时停掉进行中的听写: 麦克风不被静默占用、
    // 转写不会继续写进已隐藏的输入框(2026-12-07 审查 P3)
    if (view.value === "transfer" && next !== "transfer" && onLeaveComposer) onLeaveComposer();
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
    // 离开 send 标签(输入框所在)同样停听写(config 分支经 setView 再停一次, 幂等无害)
    if (tab !== "send" && onLeaveComposer) onLeaveComposer();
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
