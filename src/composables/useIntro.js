// 软件介绍页 composable: 桌面端全屏 overlay(设计稿见 docs/design/软件介绍页设计稿.html)。
// 依赖经参数注入(路由/Toast/环境), 不依赖组件作用域。

import { ref, defineAsyncComponent } from "vue";

export function useIntro({ showToast, setView, mobileShell }) {
  const introShow = ref(false);
  const Intro = defineAsyncComponent({
    loader: () => import("../Intro.vue"),
    timeout: 10000,
    onError: (_err, _retry, fail) => {
      introShow.value = false;
      showToast("介绍页加载失败，请刷新页面重试", "error");
      fail();
    },
  });
  function openIntro() { introShow.value = true; }
  function closeIntro() { introShow.value = false; }
  function onIntroService() {
    closeIntro();
    // 手机壳没有桌面服务中心页(模板只在 isRealDesktop 渲染 service)，
    // 点介绍页主按钮应落到移动设置页(LOCAL/CONFIG)，否则主区空白。
    setView(mobileShell ? "settings" : "service");
  }
  function onIntroTransfer() { closeIntro(); setView("transfer"); }
  return { introShow, Intro, openIntro, closeIntro, onIntroService, onIntroTransfer };
}
