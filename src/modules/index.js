import { createModuleRegistry, defineModule } from "./registry.js";

// 新增页面时在此登记: 旧入口别名、环境边界和标题只维护一份。
const APP_MODULES = [
  defineModule("transfer", {
    title: "消息发送", order: 10,
    aliases: ["files", "chat", "discover"],
  }),
  defineModule("remote", {
    title: "远程设备", order: 15,
    available: ({ isRealDesktop, previewRemote }) => isRealDesktop === true || previewRemote === true,
  }),
  defineModule("mirror", {
    title: "手机投屏", order: 17,
    aliases: ["phone", "phone-mirror", "cast"],
    available: ({ isRealDesktop, previewMirror }) => isRealDesktop === true || previewMirror === true,
  }),
  defineModule("service", {
    title: "服务中心", order: 20,
    // 收紧为 isRealDesktop(2027-01-01 深检 P3 门控漂移): 移动壳无任何
    // setView("service") 路径且模板层拒绝, registry 层放行是潜伏死分支
    available: ({ isRealDesktop, previewMobile }) =>
      isRealDesktop === true || previewMobile === true,
  }),
  defineModule("settings", {
    title: "CC设置", order: 30,
    available: ({ isDesktop, previewMobile }) => isDesktop === true || previewMobile === true,
  }),
  defineModule("pet", {
    title: "悬浮二维码", order: 40, navigation: false,
    available: ({ isQrPetWindow }) => isQrPetWindow === true,
  }),
];

export function createAppModules(context) {
  return createModuleRegistry(APP_MODULES, context);
}
