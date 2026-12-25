// Pet 贴边悬浮码域单源（2026-12-15 自 App.vue 抽出）：几何落位/吸附/悬停/自愈/
// 拖拽上传/开关跨窗同步。依赖全部参数注入；窗口/事件 API 与 DPI 类型自 import。
// 迁移纪律：函数体逐字搬运，内部拓扑（petApply↔_petApply↔petSerialize↔setPetExpanded）
// 保持原样；初始化顺序（petPlaced Promise → pref 权威值 → petPrefsReady 放行 → 启停补
// 执行 → syncPetVisibility）与原 onMounted 一致。
import { ref, watch, onMounted, onUnmounted, nextTick } from "vue";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { availableMonitors, cursorPosition, currentMonitor, primaryMonitor } from "@tauri-apps/api/window";
import { LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize } from "@tauri-apps/api/dpi";
import { emit, listen } from "@tauri-apps/api/event";
import { createPetActivityTracker } from "../pet-activity";

// 诊断开关（原 App.vue DIAG_ENABLED）：petDiag 落盘依赖
const DIAG_ENABLED = (() => { try { return localStorage.getItem("wft-diag") === "1"; } catch (e) { return false; } })();

export function usePetWindow({
  isDesktop, isQrPetWindow, isRealDesktop,
  running, qrData,                 // refs（useQrShare/服务中心状态）
  syncQr,                          // () => Promise（pet 窗 running 变化时重生成二维码）
  tauriInvoke, showToast, diagTick,
  curNickOf,                       // () => string（拖入上传的 uploader 头）
}) {
  /* ---------- 连接二维码/地址分享: composable useQrShare 集中管理（App.vue） ---------- */
  /* ---------- 二维码开关：主窗/Pet 窗共享状态，权威值在 Rust pref ---------- */
  const qrFloatEnabled = ref((() => {
    try { return localStorage.getItem("wft-qr-float-enabled") !== "0"; } catch (e) { return true; }
  })());

  /* ---------- Pet: 贴边收拢的悬浮码 ----------
     收拢 = 呼吸圆点贴边"漏一半"(窗口中心压边缘线, 64px 圆点半隐半露, 四周 16px 透明缓冲
     即"鼠标靠近"命中区); 指针停留 1.5s = 滑出展开 136×190 扫码卡(纯预览, 离开 250ms 内收拢);
     拖动松手吸附最近边(在哪块屏就吸哪块屏的边, 支持扩展屏)。
     dock 记忆带显示器锚(mon={name,x,y}), 重启恢复到同一块屏; 记忆屏离线时
     落当前屏且不改锚, 插回后由 heal 巡检自动归位。首次落位完成前不 show,
     防止先在 Rust 默认位(主屏左缘)闪现。
     窗口尺寸与位置全部由本窗 setSize/setPosition 同步(逻辑px):
     收拢 96×96(= Rust PET 窗初始 inner_size) / 展开 136×190。
     startDragging 是异步原生拖拽(macOS/Linux 发起即返回), 不能当"拖完"信号 ——
     吸附挂在 onMoved 静默 140ms 的防抖上, 拖拽/系统移窗停顿后统一贴边。 */
  const PET_ORB_W = 96, PET_ORB_H = 96, PET_CARD_W = 136, PET_CARD_H = 190;
  /* 拖拽/上传模式专用尺寸: 外环与上下标签需要更大舞台(参照设计稿比例) */
  const PET_DROP_W = 180, PET_DROP_H = 210;
  const PET_DOCK_KEY = "wft-qr-pet-dock";
  const qrPetExpanded = ref(false);   // 几何态: 决定窗口尺寸与半隐/贴边(petApply 执行时读它)
  const qrPetShown = ref(false);      // 展示态: 模板 expanded class —— 与几何态解耦, 过渡零挤压帧
  const petEdge = ref("left");        // 当前吸附边(模板按它放状态点/面板滑入方向)
  const petNotify = ref(false);       // 外圈绿点: 新文件/新消息，直到回到主窗查看
  const petDropActive = ref(false);   // OS 文件拖到球上
  const petUploading = ref(false);
  const petUploadPct = ref(0);
  const petUploadDone = ref(false);
  const petUploadError = ref("");
  const petDropCount = ref(0);
  const petCopied = ref(false);
  const petHint = ref(false);
  function petDropVisible() {
    return petDropActive.value || petUploading.value || petUploadDone.value || !!petUploadError.value;
  }
  const petMenuOpen = ref(false);
  let petDragUnlisten = null, petProgressUnlisten = null, petCopyUnlisten = null;
  let petCopiedTimer = null, petUploadTimer = null;
  const petMainActive = ref(false);   // 可见且未最小化且获得焦点，才视为正在查看
  const petActivity = createPetActivityTracker();
  let petMainStateVersion = 0;
  let petMainStateQuery = null;
  let petDock = null;                 // { edge, cross(沿边中心, 相对工作区逻辑px), mon?:{name,x,y}(显示器锚) }
  let petPlaced = null;               // 首次成功落位 Promise: show 前 await, 防主屏默认位闪现
  let petPlacedResolve = null;
  let petWaFallback = false;          // 最近一次落位用了兜底屏(记忆显示器离线), 目标屏回归后 heal 归位
  let petPress = null;
  let petResizing = false;            // 程序化改窗口期间忽略 onMoved 吸附, 防缩放-悬停抖动回环
  let petOpDepth = 0;                 // 几何操作并发深度: 定时器清 petResizing 前复查, 防后继任务中途被放行
  let petSnapTimer = null;
  let unlistenPetMoved = null;
  let unlistenMainVis = null;
  let petPollTimer = null;
  let petHealTimer = null;    // 显示器拓扑变化(睡眠/改分辨率/拔屏)后窗口落屏外的自愈巡检
  let petHoverTimer = null;   // 靠近后须停留 1.5s 才展开(路过不弹, 意图明确才出码)
  let petCloseTimer = null;   // 离开后 250ms 宽限再收起(指针在边界抖动不闪断)
  let petDropLeaveTimer = null;   // 拖拽 leave 宽限 400ms: 窗口缩放会重发 enter/leave, 防尺寸来回跳闪
  function petCancelDropLeave() {
    if (petDropLeaveTimer) { clearTimeout(petDropLeaveTimer); petDropLeaveTimer = null; }
  }
  const petClamp = (v, a, b) => Math.min(Math.max(v, a), b);
  /* Windows 混合 DPI: tao 把 LogicalPosition/LogicalSize 按**窗口当前所在屏**的缩放
     换算成物理像素。Pet 的目标屏(记忆屏/扩展屏)与窗口当前屏缩放不同时, 落位会算错并
     永久出屏(heal 每 30s 用同一错误公式重算 → 死循环)。Windows 下直接给物理坐标/
     物理尺寸, 由目标屏的 scaleFactor 自行换算, 绕开 tao 的"当前屏"假设。
     macOS/Linux 的全局坐标系是逻辑点, 保持 Logical 才不会跨屏漂移。 */
  const isWindows = /Windows/i.test(navigator.userAgent);
  function petPosArg(x, y, sf) {
    return isWindows
      ? new PhysicalPosition(Math.round(x * sf), Math.round(y * sf))
      : new LogicalPosition(x, y);
  }
  function petSizeArg(w, h, sf) {
    return isWindows
      ? new PhysicalSize(Math.round(w * sf), Math.round(h * sf))
      : new LogicalSize(w, h);
  }

  /* 显示器身份: {name, x, y}(物理原点) —— dock 记忆靠它跨重启定位到同一块屏。
     同名多屏(双联同款)用原点就近; 系统改名但位置没动 → 退化按原点匹配。 */
  function petMonIdentity(mon) {
    return { name: mon.name || "", x: mon.position.x, y: mon.position.y };
  }
  async function petFindMonitor(id) {
    if (!id || typeof id.name !== "string" || !Number.isFinite(id.x) || !Number.isFinite(id.y)) return null;
    let list = [];
    try { list = await availableMonitors(); } catch (e) { return null; }
    const dist = (m) => Math.abs(m.position.x - id.x) + Math.abs(m.position.y - id.y);
    const byName = list.filter((m) => (m.name || "") === id.name);
    if (byName.length) { byName.sort((a, b) => dist(a) - dist(b)); return byName[0]; }
    return list.find((m) => m.position.x === id.x && m.position.y === id.y) || null;
  }
  function petMonWa(mon, viaFallback) {
    const sf = mon.scaleFactor || 1;
    const wa = mon.workArea;
    return {
      x: wa.position.x / sf, y: wa.position.y / sf,
      w: wa.size.width / sf, h: wa.size.height / sf,
      sf, id: petMonIdentity(mon), viaFallback: !!viaFallback,
    };
  }
  /* 工作区(避开任务栏/Dock, 逻辑px) + 缩放比 + 显示器身份(id); 拿不到则 null。
     preferDock=true: 先找 dock 记忆的显示器(启动恢复/展开落位/自愈 —— 不这样会
     按窗口当前所在的主屏解析, 重启后从扩展屏跳回主屏); 记忆屏离线则退当前屏并
     标 viaFallback(不改锚, 插回后 heal 归位)。
     preferDock=false: 就近当前屏 —— 拖拽吸附专用, 松手在哪块屏就吸哪块屏的边。 */
  async function petWorkArea(preferDock) {
    try {
      if (preferDock && petDock && petDock.mon) {
        const m = await petFindMonitor(petDock.mon);
        if (m) return petMonWa(m, false);
        // 记忆屏不在线: 退当前屏, viaFallback 提醒调用方别回写 cross/mon
        const cur = await petWorkArea(false);
        return cur ? { ...cur, viaFallback: true } : null;
      }
      // 必须用模块级 currentMonitor(): WebviewWindow 实例上没有该方法
      // (win.currentMonitor() 会 TypeError 被静默吞掉, 从 v1.1.9 起一直走
      //  availableMonitors()[0] 兜底 = 永远主屏 —— 球拖到扩展屏会被吸回主屏的根因)。
      // 模块级版本经 plugin:window|current_monitor 注入调用方窗口, 返回球所在屏。
      let mon = null;
      try { mon = await currentMonitor(); } catch (e) { diagTick("app:catch", e); }
      if (!mon) {
        // currentMonitor 拿不到时按几何选屏(全部换算到逻辑点比较, 跨屏混 DPI 安全):
        // 窗口中心落在哪块屏就用哪块, 落空再退 [0]
        try {
          const win = getCurrentWebviewWindow();
          const [lp, ls, winSf] = await Promise.all([
            win.outerPosition(), win.outerSize(), win.scaleFactor(),
          ]);
          // Windows 全物理空间比较; 其他平台统一到全局逻辑点(混合 DPI 安全)
          const cx = isWindows ? lp.x + ls.width / 2 : lp.x / winSf + ls.width / winSf / 2;
          const cy = isWindows ? lp.y + ls.height / 2 : lp.y / winSf + ls.height / winSf / 2;
          const list = await availableMonitors();
          mon = list.find((m) => {
            const sf = m.scaleFactor || 1;
            const x = isWindows ? m.position.x : m.position.x / sf;
            const y = isWindows ? m.position.y : m.position.y / sf;
            const w = isWindows ? m.size.width : m.size.width / sf;
            const h = isWindows ? m.size.height : m.size.height / sf;
            return cx >= x && cx < x + w && cy >= y && cy < y + h;
          }) || list[0] || null;
        } catch (e) { diagTick("app:catch", e); }
      }
      if (!mon) return null;
      return petMonWa(mon, false);
    } catch (e) { return null; }
  }
  /* 吸附位姿: 边缘 + 沿边中心 → 窗口左上角(逻辑px), 跨轴夹紧在工作区内。
     collapsed=收拢: 窗口中心压边缘线(圆点漏一半在屏内); expanded=展开: 完整贴边不越界。 */
  function petDockPos(edge, cross, w, h, wa, collapsed) {
    if (!collapsed) {
      // 展开: 完整贴边, 面板中心对齐 cross
      if (edge === "left" || edge === "right") {
        return {
          x: edge === "left" ? wa.x : wa.x + wa.w - w,
          y: wa.y + petClamp(cross - h / 2, 0, Math.max(0, wa.h - h)),
        };
      }
      return {
        x: wa.x + petClamp(cross - w / 2, 0, Math.max(0, wa.w - w)),
        y: edge === "top" ? wa.y : wa.y + wa.h - h,
      };
    }
    // 收拢: **球心**压边缘线(漏一半), cross 语义 = 球心(与历史 dock 数据兼容); 球在 96×96 窗内居中
    const orbYo = h / 2;
    if (edge === "left" || edge === "right") {
      return {
        x: edge === "left" ? wa.x - w / 2 : wa.x + wa.w - w / 2,
        y: wa.y + petClamp(cross - orbYo, 0, Math.max(0, wa.h - h)),
      };
    }
    return {
      x: wa.x + petClamp(cross - w / 2, 0, Math.max(0, wa.w - w)),
      y: edge === "top" ? wa.y - orbYo : wa.y + wa.h - orbYo,
    };
  }
  /* 同步吸附边(模板 edge-* class: 状态点贴可见侧 / 面板滑入方向) */
  function setPetDock(d) {
    petDock = d;
    if (d) petEdge.value = d.edge;
  }
  /* 最近边吸附: 距离并列时按 left→right→top→bottom 优先(默认停左侧) */
  function petNearestDock(rect, wa) {
    const cands = [
      ["left", rect.x - wa.x],
      ["right", (wa.x + wa.w) - (rect.x + rect.w)],
      ["top", rect.y - wa.y],
      ["bottom", (wa.y + wa.h) - (rect.y + rect.h)],
    ];
    cands.sort((a, b) => a[1] - b[1]);   // ES2019 起稳定排序, 等距保持声明顺序
    const edge = cands[0][0];
    return {
      edge,
      cross: (edge === "left" || edge === "right")
        ? rect.y + rect.h / 2 - wa.y
        : rect.x + rect.w / 2 - wa.x,
    };
  }
  /* 保存吸附记忆: Rust 文件为权威来源(同步落盘, 重启不丢); localStorage 仅作历史兜底缓存。
     invoke 串行化 —— 快速连续保存(展开/收拢/吸附连发)时防止后写覆盖新值。 */
  let petSaveChain = Promise.resolve();
  function petSaveDock() {
    if (!petDock) return;
    const s = JSON.stringify(petDock);
    try { localStorage.setItem(PET_DOCK_KEY, s); } catch (e) { diagTick("app:catch", e); }
    if (isDesktop) {
      petSaveChain = petSaveChain
        .then(() => tauriInvoke("save_pet_dock_cmd", { dock: s }))
        .catch(() => {});
    }
  }
  /* 诊断落盘: 每类事件独立 pref 文件(单文件 last-write-wins 会把 enter/fire 盖掉),
     载荷带时间戳 —— 读一组 pet-dbg-* 即可还原完整时序 */
  function petDiag(o) {
    if (!isDesktop || !DIAG_ENABLED) return;
    try {
      const key = "pet-dbg-" + String(o.fn || "x").replace(/[^a-z0-9-]/g, "").slice(0, 16);
      tauriInvoke("save_text_pref_cmd", {
        key,
        value: JSON.stringify({ t: Date.now(), ...o }).slice(0, 480),
      }).catch(() => {});
    } catch (e) { diagTick("app:catch", e); }
  }
  /* isVisible 包含后台和部分平台的最小化窗口，不能当作“用户已读”。
     新内容到达时复查原生窗口状态；焦点事件与定时查询一起兜底。 */
  async function markPetNotify() {
    if (!isQrPetWindow) return;
    await petSyncMainState();
    if (!petMainActive.value) petNotify.value = true;
  }
  function petApplyMainState(state) {
    petMainActive.value = state?.active === true;
    if (petMainActive.value) petNotify.value = false;
  }
  function petSyncMainState() {
    if (petMainStateQuery) return petMainStateQuery;
    const version = petMainStateVersion;
    petMainStateQuery = tauriInvoke("main_visible_cmd")
      .then((r) => {
        // 查询在途时的新焦点事件优先，迟到的旧快照不能覆盖它。
        if (r?.ok && version === petMainStateVersion) petApplyMainState(r);
      })
      .catch(() => {})
      .finally(() => { petMainStateQuery = null; });
    return petMainStateQuery;
  }
  function petParseDock(s) {
    try {
      const d = JSON.parse(s || "null");
      if (d && ["left", "right", "top", "bottom"].includes(d.edge) && Number.isFinite(d.cross)) {
        // mon(显示器锚)可选: 旧格式没有 —— 剥掉脏数据, 首次落位按当前屏补锚
        const m = d.mon;
        if (m && typeof m === "object" && typeof m.name === "string"
            && Number.isFinite(m.x) && Number.isFinite(m.y)) {
          d.mon = { name: m.name, x: m.x, y: m.y };
        } else delete d.mon;
        return d;
      }
    } catch (e) { diagTick("app:catch", e); }
    return null;
  }
  function petLoadDockLocal() {
    try { return petParseDock(localStorage.getItem(PET_DOCK_KEY)); } catch (e) { return null; }
  }
  /* Rust 文件优先(可靠), localStorage 兜底(迁移旧记忆); 都没有 → null 用默认左侧中部 */
  async function petLoadDock() {
    try {
      const r = await tauriInvoke("load_pet_dock_cmd");
      const d = r?.ok ? petParseDock(r.dock) : null;
      if (d) return d;
    } catch (e) { diagTick("app:catch", e); }
    return petLoadDockLocal();
  }
  /* 几何操作单飞串行: 展开/收拢/吸附/锁屏重试落位可能并发, 交错 setSize/setPosition
     会产生"卡片配收拢位姿"错配 —— 诊断 pref-pet-last 实锤过(136×190 卡片被按半隐
     算到 y=-70, 二维码出血一半)。所有几何变更排队执行, 永不交叠。 */
  let petOpChain = Promise.resolve();
  function petSerialize(fn) {
    const run = petOpChain.then(fn, fn);   // 前序失败不阻塞后续
    petOpChain = run.then(() => {}, () => {});
    return run;
  }
  /* 改窗口尺寸并按吸附记忆落位; 尺寸/位姿在"执行时"从 ref 推导(同源), 返回是否成功 */
  async function petApply() {
    return petSerialize(_petApply);
  }
  async function _petApply() {
    petResizing = true;
    petOpDepth++;
    try {
      const win = getCurrentWebviewWindow();
      let wa = await petWorkArea(true);   // 记忆屏优先: 启动恢复不能按当前(主屏)屏解析
      if (!wa) {   // currentMonitor 偶发拿不到: 等 300ms 重试一次再判失败
        await new Promise((r) => setTimeout(r, 300));
        wa = await petWorkArea(true);
      }
      if (!wa) { petDiag({ fn: "apply-fail", why: "wa" }); return false; }
      if (!petDock) { petDiag({ fn: "apply-fail", why: "dock" }); return false; }
      petWaFallback = !!wa.viaFallback;   // 记忆屏离线中: heal 见它回归后主动归位
      // 展开扫码卡、复制提示、拖拽/上传提示都用卡片尺寸; 后两者只显示球+标签。
      // 拖拽/上传模式专用更大尺寸: 外环放大后需要额外舞台(终审 UX 批)
      const drop = petDropVisible();
      const expanded = qrPetExpanded.value || petHint.value || drop;
      const w = drop ? PET_DROP_W : expanded ? PET_CARD_W : PET_ORB_W;
      const h = drop ? PET_DROP_H : expanded ? PET_CARD_H : PET_ORB_H;
      const pos = petDockPos(petDock.edge, petDock.cross, w, h, wa, !drop && !expanded);
      // 顺序按状态走, 过渡期间永不露出屏幕外:
      // 展开 = 先就位(完整贴边)再放大(原点固定向屏内生长); 收拢 = 先缩小再滑入半隐
      if (drop) {
        // 拖拽态: 先扩大再移动 —— 拖拽目标检测依赖窗口矩形, 先移窗会让指针瞬间脱离
        // 窗口触发 leave→enter 循环(悬浮码闪烁主因); 原位扩大后指针始终在窗口内。
        await win.setSize(petSizeArg(w, h, wa.sf));
        await win.setPosition(petPosArg(pos.x, pos.y, wa.sf));
      } else if (expanded) {
        await win.setPosition(petPosArg(pos.x, pos.y, wa.sf));
        await win.setSize(petSizeArg(w, h, wa.sf));
      } else {
        await win.setSize(petSizeArg(w, h, wa.sf));
        await win.setPosition(petPosArg(pos.x, pos.y, wa.sf));
      }
      if (!wa.viaFallback) {
        // 跨轴被夹紧时锚点会偏移 → 回写实际锚点; 收拢态锚点=球心(A布局纵向偏移48)
        petDock.cross = (petDock.edge === "left" || petDock.edge === "right")
          ? pos.y + h / 2 - wa.y
          : pos.x + w / 2 - wa.x;
        // 老记忆(无 mon)首次在某块屏落位 → 补显示器锚, 之后重启才能回到这块屏
        if (!petDock.mon && wa.id) petDock.mon = wa.id;
      }
      // viaFallback(记忆屏离线)时 cross/mon 都不回写: 保持原锚, 插回后按原记忆归位
      petSaveDock();
      petDiag({ fn: "apply", expanded, w, h, pos, dock: petDock, wa });
      return true;
    } catch (e) {
      console.warn("悬浮码落位失败:", e);
      petDiag({ fn: "apply-fail", why: String(e).slice(0, 100) });
      return false;
    } finally {
      petOpDepth = Math.max(0, petOpDepth - 1);
      setTimeout(() => { if (petOpDepth <= 0) petResizing = false; }, 160);
    }
  }
  /* 松手/系统移窗静默后: 找最近边缘贴上去并持久化。
     移窗静默 = 拖拽真正结束的信号(startDragging 是异步原生拖拽, 拿不到结束回调)。 */
  async function petSnap() {
    return petSerialize(_petSnap);
  }
  async function _petSnap() {
    petResizing = true;
    petOpDepth++;
    try {
      const win = getCurrentWebviewWindow();
      const wa = await petWorkArea(false);   // 吸附按"当前所在屏"算 —— 拖到扩展屏就吸扩展屏的边
      if (!wa || !petDock) return;
      const p = await win.outerPosition();
      const s = await win.outerSize();
      // Windows: 物理矩形先对齐目标屏物理原点, 再换算成与 wa 同一逻辑空间的矩形
      const rect = isWindows
        ? {
            x: wa.x + (p.x - wa.x * wa.sf) / wa.sf,
            y: wa.y + (p.y - wa.y * wa.sf) / wa.sf,
            w: s.width / wa.sf,
            h: s.height / wa.sf,
          }
        : { x: p.x / wa.sf, y: p.y / wa.sf, w: s.width / wa.sf, h: s.height / wa.sf };
      // 位姿按"窗口当前实际尺寸"推导(96→收拢半隐 / 136→展开贴边), 不信 ref ——
      // 过渡期 ref 与窗口尺寸会短暂错配, 信 ref 会把卡片按半隐算出去(出血一半)
      const collapsed = rect.w < (PET_ORB_W + PET_CARD_W) / 2;
      setPetDock(petNearestDock(rect, wa));
      const pos = petDockPos(petDock.edge, petDock.cross, rect.w, rect.h, wa, collapsed);
      await win.setPosition(petPosArg(pos.x, pos.y, wa.sf));
      petDock.cross = (petDock.edge === "left" || petDock.edge === "right")
        ? rect.y + rect.h / 2 - wa.y
        : rect.x + rect.w / 2 - wa.x;
      if (wa.id) petDock.mon = wa.id;   // 拖到哪块屏就把锚迁到哪块屏(重启回这块屏)
      petWaFallback = false;            // 用户主动落位 = 已在实屏上, 不再等 heal 归位
      petSaveDock();
      petDiag({ fn: "snap", collapsed, rect, dock: petDock, pos, wa });
    } catch (e) {
      console.warn("悬浮码吸附失败:", e);
    } finally {
      petPress = null;   // 拖拽结束(移窗静默=松手), 清掉按压残留
      petOpDepth = Math.max(0, petOpDepth - 1);
      setTimeout(() => { if (petOpDepth <= 0) petResizing = false; }, 160);
    }
  }
  /* 展开/收起: 先切状态让 CSS 就位, 再改窗口尺寸(顺序反了会先撑出一个巨型呼吸球帧) */
  async function setPetExpanded(v) {
    if (!isQrPetWindow) return;
    if (v) petHint.value = false;   // 真正展开扫码卡时退出复制提示态
    // 快路径要求"几何+展示"双 ref 都一致才跳过 —— 只比 geo 的话, geo 卡 true 而
    // shown/window 未收敛的半途态会被当成"已展开"永久跳过, 悬停再也唤不醒(自愈入口)
    if (qrPetExpanded.value === v && qrPetShown.value === v) return;
    // 整段(意图翻转+落位+展示切换)进串行队列: 快速"展开→收起"连点时, 若只排队 petApply,
    // 完成回调拿着入队时的旧 v 会把 shown 设回 true 而窗口已按收拢态缩到 96 —— 出现
    // "96 小窗里显示扫码卡"的错配。队内完成态一律以执行时的几何态为准。
    return petSerialize(async () => {
      if (qrPetExpanded.value === v && qrPetShown.value === v) return;   // 排队期间已被覆盖
      qrPetExpanded.value = v;
      // 展示态切换时机 = 过渡零挤压的关键:
      // 收拢先切回球(球在大窗里居中不难看)再缩窗; 展开先放大窗(球随窗居中)再切卡片
      if (!v) qrPetShown.value = false;
      const ok = await _petApply();
      if (ok) {
        qrPetShown.value = qrPetExpanded.value;   // 跟随执行时几何态, 不用入队时的 v
      } else {
        qrPetExpanded.value = !v;                 // 回滚意图
        qrPetShown.value = qrPetExpanded.value;
        petSerialize(_petApply).catch(() => {});  // 队尾补一次, 把窗口尺寸拉回回滚态
      }
    });
  }
  function petClearHoverTimers() {
    clearTimeout(petHoverTimer); petHoverTimer = null;
    clearTimeout(petCloseTimer); petCloseTimer = null;
  }
  /* 悬停触发 = 纯存在性判断: 指针在圆点上停满 1.5s 即展开, 离开即取消。
     在场判定的权威来源是 petPollPresence(轮询光标 vs 窗口矩形) ——
     mouseenter/leave 是"边界过渡事件", 窗口被程序化移动/页面重载后 WebKit 会丢失
     进出配对(认为指针一直在窗内 → enter 永不再发), 实测"点击正常、悬停永不触发"。
     mouseenter/leave 仅作加速通道, 与轮询结果经 petSetOver 去重汇合。 */
  let petOverOrb = false;          // 轮询/边界事件共用的"在场"状态(只在穿越边界时动作)
  function petSetOver(over) {
    if (over === petOverOrb) return;
    petOverOrb = over;
    if (over) {
      clearTimeout(petCloseTimer); petCloseTimer = null;   // 回到球上: 取消待收起
      if (qrPetShown.value) return;                        // 已展开无需再计时
      // 复制提示 / 右键菜单期间不弹二维码; 结束后再按悬停规则重新计时
      if (petCopied.value || petMenuOpen.value || petDropVisible()) return;
      if (petHoverTimer) return;
      petDiag({ fn: "enter", geo: qrPetExpanded.value, shown: qrPetShown.value });
      petHoverTimer = setTimeout(() => {
        petHoverTimer = null;
        if (petCopied.value || petMenuOpen.value || petDropVisible()) return;
        petDiag({ fn: "expand-fire", geo: qrPetExpanded.value, shown: qrPetShown.value });
        setPetExpanded(true);   // 停留满 1.5s 才滑出二维码
      }, 1500);
    } else {
      clearTimeout(petHoverTimer); petHoverTimer = null;   // 没满 1.5s 就走 = 路过, 不弹
      // 必须在"几何态或展示态任一为展开"时排收起: 展开落位尚未完成时 qrPetShown 还是
      // false, 只看它会让离开事件被吞掉 —— 窗口随后展开却永远不再收到 leave(卡展开)
      if (qrPetShown.value || qrPetExpanded.value) {
        petDiag({ fn: "leave", geo: qrPetExpanded.value, shown: qrPetShown.value });
        petCloseTimer = setTimeout(() => {
          petCloseTimer = null;
          if (!petOverOrb) setPetExpanded(false);   // 250ms 内又回到球上则取消收起
        }, 250);
      }
    }
  }
  function petEnter() { petSetOver(true); }    // 加速通道(可能因边界状态丢失而不发, 不作依赖)
  function petLeave() { petSetOver(false); }
  /* 复制成功提示: 球保持可见, 窗口临时放到卡片尺寸, 呼吸环下方显示「已复制 访问地址」;
     提示期间抑制二维码, 结束后若指针仍停在球上再按 1.5s 悬停规则展开。 */
  function showPetCopyHint() {
    if (!isQrPetWindow || petDropVisible()) return;
    petCopied.value = true;
    petHint.value = true;
    petClearHoverTimers();
    if (qrPetExpanded.value) { qrPetExpanded.value = false; qrPetShown.value = false; }
    petApply().catch(() => {});
    clearTimeout(petCopiedTimer);
    petCopiedTimer = setTimeout(() => {
      petCopied.value = false;
      petHint.value = false;
      petApply().catch(() => {});
      if (petOverOrb && !petMenuOpen.value && !petHoverTimer && !qrPetShown.value) {
        petHoverTimer = setTimeout(() => {
          petHoverTimer = null;
          if (!petCopied.value && !petMenuOpen.value) setPetExpanded(true);
        }, 1500);
      }
    }, 1800);
  }
  /* 在场轮询: 每 250ms 查光标是否落在本窗矩形内(物理像素) —— 命中测试级可靠,
     与窗口移动/页面重载/边界事件状态完全无关 */
  let petPollOkLogged = false;
  let petPollBusy = false;   // 上一拍未落定不叠新拍: native 拖拽/锁屏期 invoke 挂起时,
                             // 250ms 间隔会堆叠批次, 唤醒后集中 settle 造成突发风暴
  async function petPollPresence() {
    if (petResizing || petPollBusy) return;   // 落位期间窗口在动, 等下一拍
    petPollBusy = true;
    try {
      const win = getCurrentWebviewWindow();
      // 跨屏坐标空间换算(混 DPI 必须统一到全局逻辑点再比较):
      // - cursorPosition raw = 全局逻辑点 × 主屏 sf(tao util::cursor_position 固定
      //   乘 primary_monitor().scale_factor) —— 球在扩展屏(sf1)而主屏 sf2 时,
      //   不换算则光标值翻倍, 悬停永远判不中(扩展屏上悬停失效的根因);
      // - outerPosition raw = 逻辑点 × 窗口所在屏 sf, 除以 win.scaleFactor() 即逻辑点
      const [p, pos, size, winSf, pri, mons] = await Promise.all([
        cursorPosition(), win.outerPosition(), win.outerSize(),
        win.scaleFactor(), primaryMonitor().catch(() => null), availableMonitors().catch(() => []),
      ]);
      // 主屏 sf: primaryMonitor 权限缺失/拿不到时退化为"原点 (0,0) 的屏"
      // (macOS 主屏恒在全局原点), 再退化 1 —— 保证光标换算永远有基准
      const priSf = (pri && pri.scaleFactor)
        || ((mons.find((m) => m.position.x === 0 && m.position.y === 0) || {}).scaleFactor)
        || 1;
      // Windows: cursorPosition / outerPosition / outerSize 都是真实物理像素,
      // 同空间直接比较;"÷主屏 sf"只在 macOS 成立(主屏 sf≠扩展屏 sf 时在 Windows 必挂)。
      const cx = isWindows ? p.x : p.x / priSf, cy = isWindows ? p.y : p.y / priSf;
      const rx = isWindows ? pos.x : pos.x / winSf;
      const ry = isWindows ? pos.y : pos.y / winSf;
      const rw = isWindows ? size.width : size.width / winSf;
      const rh = isWindows ? size.height : size.height / winSf;
      if (!petPollOkLogged) {
        petPollOkLogged = true;
        petDiag({ fn: "poll-ok", cursor: { x: cx, y: cy }, rect: { x: rx, y: ry, w: rw, h: rh }, priSf, winSf });
      }
      const over = cx >= rx && cx < rx + rw && cy >= ry && cy < ry + rh;
      petSetOver(over);
    } catch (e) {
      if (!petPollOkLogged) { petPollOkLogged = true; petDiag({ fn: "poll-fail", why: String(e).slice(0, 90) }); }
    } finally {
      petPollBusy = false;
    }
  }
  /* 屏幕拓扑自愈: 启动落位重试只覆盖前 ~3 分钟; 睡眠/改分辨率/拔屏后窗口若整体
     移出工作区(悬停够不到、onMoved 不触发), 30s 巡检发现即按停靠记忆重新落位。
     另覆盖扩展屏"离线兜底 → 插回归位": 上次落位用了兜底屏而这次记忆屏找得到 → 搬回。 */
  function petHealTick() {
    if (petResizing) return;
    (async () => {
      try {
        const win = getCurrentWebviewWindow();
        const wa = await petWorkArea(true);
        if (!wa) return;
        let fresh = false;
        if (!petDock) {
          setPetDock(await petLoadDock() || { edge: "left", cross: wa.h / 2 });
          fresh = true;
        }
        const monBack = petWaFallback && !wa.viaFallback;
        const p = await win.outerPosition();
        const s = await win.outerSize();
        // Windows 统一在物理像素空间比较(混合 DPI 下逻辑换算会跨屏失真)
        const cx = isWindows ? p.x + s.width / 2 : p.x / wa.sf + (s.width / wa.sf) / 2;
        const cy = isWindows ? p.y + s.height / 2 : p.y / wa.sf + (s.height / wa.sf) / 2;
        const pad = isWindows ? 16 * wa.sf : 16;
        const mx = isWindows ? wa.x * wa.sf : wa.x;
        const my = isWindows ? wa.y * wa.sf : wa.y;
        const mw = isWindows ? wa.w * wa.sf : wa.w;
        const mh = isWindows ? wa.h * wa.sf : wa.h;
        const outside = cx < mx - pad || cx > mx + mw + pad || cy < my - pad || cy > my + mh + pad;
        if (fresh || monBack || outside) {
          petDiag({ fn: "heal", fresh, monBack, cx: Math.round(cx), cy: Math.round(cy) });
          await petApply();
        }
      } catch (e) { /* 瞬时异常, 下一巡再试 */ }
    })();
  }
  function petStartTimers() {
    if (petPollTimer) return;
    petPollPresence();
    // 400ms: 悬停展开本身有 1.5s 停留门槛, 提高轮询间隔几乎无感, 但能把常驻 IPC 降三分之一
    petPollTimer = setInterval(petPollPresence, 400);
    petHealTimer = setInterval(petHealTick, 30000);
  }
  function petStopTimers() {
    clearInterval(petPollTimer); petPollTimer = null;
    clearInterval(petHealTimer); petHealTimer = null;
  }

  /* Pet 交互: 按下仅记录原点, 移动超阈值才 startDragging —— pointerdown 里立刻调会提前进入
     macOS 原生拖拽循环(吞掉后续 click, 且拿不到真实拖拽事件导致窗口不动)。未拖动松手即点按:
     打开主窗口; 拖动过则拦掉残余 click 防误触 */
  function startPetShell(event) {
    if (event.button !== 0 || !isQrPetWindow) return;
    petClearHoverTimers();   // 按下 = 点击/拖拽意图, 取消悬停展开与待收起
    // 捕获指针: 96px 收拢窗口上斜着一拉指针很快出窗, 不捕获就收不到后续 move, 12px 拖拽阈值永远凑不满
    try { event.target.setPointerCapture?.(event.pointerId); } catch (e) { diagTick("app:catch", e); }
    petPress = { x: event.clientX, y: event.clientY, dragged: false, pid: event.pointerId };
  }
  function petShellMove(event) {
    if (!petPress || petPress.dragged || !event.buttons) return; // 无按键的移动不判拖(触控板轻点常带几px抖动)
    const dx = Math.abs(event.clientX - petPress.x), dy = Math.abs(event.clientY - petPress.y);
    if (dx > 12 || dy > 12) {
      petPress.dragged = true;
      // 交棒给系统原生拖拽前先释放捕获: 原生拖拽会吞掉 pointerup, capture 残留会一直压制
      // mouseenter/mouseleave, 拖完悬停展开就再也不触发了
      try { event.target.releasePointerCapture?.(petPress.pid); } catch (e) { diagTick("app:catch", e); }
      getCurrentWebviewWindow().startDragging().catch(() => {});
    }
  }
  function petShellUp(event) {
    try { event.target.releasePointerCapture?.(event.pointerId); } catch (e) { diagTick("app:catch", e); }
  }
  function petClick(event) {
    if (!isQrPetWindow) return;
    const pressed = petPress;
    petPress = null;
    if (pressed && pressed.dragged) return; // 拖动后的残余 click
    // 点击(圆点或预览面板) = 打开主窗口, 并收起面板回到圆点 —— 预览面板不提供任何点击功能
    petClearHoverTimers();
    setPetExpanded(false);
    tauriInvoke("show_main_window_cmd").catch(() => {});
  }

  /* 悬浮码开关是主窗/Pet 窗共享状态: 两窗各自一份 Vue ref, 互不可见 —— 若一端只改本窗,
     主窗 CC设置开关不联动, 且对端状态轮询会把 Pet 重新拉起, 关闭形同失效。
     故任一端改动都写持久层 + 广播, 对端监听回写。关闭入口只保留 CC设置(圆点上不再放 ✕)。
     持久层 = Rust pref 文件(localStorage 不落盘只作会话缓存), 满足"重启后仍保持关闭"。 */
  function setQrFloatEnabled(v) {
    qrFloatEnabled.value = v;
    try { localStorage.setItem("wft-qr-float-enabled", v ? "1" : "0"); } catch (e) { diagTick("app:catch", e); }
    if (isDesktop) {
      tauriInvoke("save_text_pref_cmd", { key: "qr-float-enabled", value: v ? "1" : "0" }).catch(() => {});
      emit("qr-float://changed", { enabled: v }).catch(() => {});
    }
  }

  function toggleQrFloatEnabled() {
    setQrFloatEnabled(!qrFloatEnabled.value);
    if (isRealDesktop) {
      tauriInvoke("show_qr_pet_cmd", { show: qrFloatEnabled.value })
        .then((d) => {
          // 启动 2.5s 内 Pet 尚未完成落位时的拒绝属预期(它会自己按门控显示), 不弹错误
          if (!d?.ok && !/尚未/.test(d?.error || "")) showToast(d?.error || "悬浮二维码状态同步失败", "error");
        })
        .catch((e) => showToast(`悬浮二维码状态同步失败：${e?.message || e}`, "error"));
    }
  }

  /* 悬浮球右键: App.vue onContextMenu 的 isQrPetWindow 分支整段收编 */
  function openPetContextMenu(e) {
    e.preventDefault();
    if (petUploading.value) return;
    // 菜单弹出期间不显示二维码: 先收起扫码卡, 菜单关闭后再恢复悬停
    petMenuOpen.value = true;
    petClearHoverTimers();
    if (qrPetExpanded.value) { qrPetExpanded.value = false; qrPetShown.value = false; petApply().catch(() => {}); }
    tauriInvoke("show_pet_menu_cmd").catch(() => {}).finally(() => {
      setTimeout(() => {
        petMenuOpen.value = false;
        // 菜单关闭后指针若仍停在球上, 重新走一次悬停计时; 否则交给轮询
        petSetOver(false); petSetOver(true);
      }, 250);
    });
  }

  /* Pet 显隐只由开关决定(服务停止也常驻圆点, 用状态点表达运行/停止)。
     petPrefsReady: 开关权威值从 Rust pref 文件异步加载, 加载完才放行显隐 —— 否则启动时
     会先按 localStorage 陈旧缓存闪一下错误状态(如上次关了但缓存还是开)。 */
  let petPrefsReady = !isQrPetWindow;   // 主窗不负责 Pet 显隐, 无需等待
  async function syncPetVisibility() {
    if (!isQrPetWindow || !petPrefsReady) return;
    // 首次落位 Promise 只在 onMounted 的 Pet 初始化块里创建: setup 阶段的 immediate
    // watch 若先跑, petPlaced 还是 null, 旧逻辑会直接 show() 到 Rust 默认位。等挂载后
    // 的同步调用(预制加载完成处)再显示
    if (qrFloatEnabled.value && !petPlaced) return;
    const win = getCurrentWebviewWindow();
    if (qrFloatEnabled.value) {
      // 隐藏→显示且上次停在展开态: 先收回圆点 —— 指针并不在窗内, 不会自己触发 leave 收起
      try {
        if (!(await win.isVisible()) && qrPetExpanded.value) await setPetExpanded(false);
      } catch (e) { diagTick("app:catch", e); }
      // 等首次落位完成再显: Rust 建窗时落在主屏默认位, 先 show 会从主屏闪一下
      // 再跳到记忆屏(扩展屏场景尤其明显)。petPlaced 有 2.5s 兜底, 不会永远不显示。
      if (petPlaced) await petPlaced;
      // 异步等待期间用户可能已关闭悬浮码；迟到的 show 不能再把窗口拉回来。
      if (!qrFloatEnabled.value) { win.hide(); return; }
      win.show();
    } else win.hide();
  }
  watch([running, qrData, qrFloatEnabled], () => { syncPetVisibility(); }, { immediate: true });
  // 悬浮码关闭 = Pet 窗隐藏: 停止 WS/聊天/文件轮询, 否则一个看不见的小窗仍持续耗电耗连接。
  // 重新开启时恢复(地址/配对态不变, 直接重连即可)
  if (isQrPetWindow) {
    watch(qrFloatEnabled, (v) => {
      if (!petPrefsReady) return;
      // 经 hooks 委托的 P 封装触达 App.vue 启停(深检 P2-17: 原漏写后缀,
      // refreshStatus/stopPolling 等在模块内未定义, 切换即抛 ReferenceError,
      // 关闭分支 closeWs 永不执行 → 隐藏小窗 WS/轮询不停)
      if (v) { petStartTimers(); startPolling(); refreshStatusP(); connectWsP(); }
      else { petStopTimers(); stopPollingP(); closeWsP(false); }
    });
  }

  watch(running, () => {
    if (!isQrPetWindow) return;
    syncQr();
  });

  /* ---------- 生命周期: pet 域监听/定时器/初始化随本 composable 注册 ---------- */
  /* pet 窗启停需要触达 App.vue 的轮询/WS（startPolling/refreshStatus/connectWs/
     closeWs/stopPolling）：经 hooks 委托注入，调用点与原实现逐字同序 */
  let hooks = {};
  function startPolling() { hooks.startPolling(); }
  function refreshStatusP() { hooks.refreshStatus(); }
  function connectWsP() { hooks.connectWs(); }
  function closeWsP(...args) { hooks.closeWs(...args); }
  function stopPollingP() { hooks.stopPolling(); }
  function bindPetLifecycleHooks(h) { hooks = h || {}; }

  onMounted(() => {
    // 悬浮球: OS 原生文件拖入 + 进度/复制反馈事件(仅 pet 窗注册)
    if (isQrPetWindow) {
      (async () => {
        try {
          getCurrentWebview().onDragDropEvent(async (event) => {
            const p = event.payload;
            if (p.type === "enter" || p.type === "over") {
              if (petUploading.value) return;
              if (Array.isArray(p.paths) && p.paths.length) petDropCount.value = p.paths.length;
              petCancelDropLeave();   // 回到窗口内: 取消待收起的宽限
              if (!petDropActive.value) {
                petDropActive.value = true;
                petUploadError.value = "";
                petHint.value = false;
                petClearHoverTimers();
                if (qrPetExpanded.value) { qrPetExpanded.value = false; qrPetShown.value = false; }
                petApply().catch(() => {});
              }
              return;
            }
            if (p.type === "leave") {
              // 宽限收起: 拖拽时窗口尺寸/位置变化(进入 drop 模式会放大 + 移动)会让系统
              // 重发 enter/leave; 立即收起会陷入 96↔180 尺寸来回切换 = 悬浮码闪烁。
              petCancelDropLeave();
              petDropLeaveTimer = setTimeout(() => {
                petDropLeaveTimer = null;
                if (petUploading.value) return;   // 上传中保持展示
                petDropActive.value = false;
                if (!petDropVisible()) petApply().catch(() => {});
              }, 400);
              return;
            }
            if (p.type !== "drop") return;
            petCancelDropLeave();
            petDropActive.value = false;
            if (!p.paths || !p.paths.length || petUploading.value) {
              if (!petDropVisible()) petApply().catch(() => {});
              return;
            }
            petDropCount.value = p.paths.length;
            petUploading.value = true;
            petUploadPct.value = 0;
            petUploadDone.value = false;
            petUploadError.value = "";
            clearTimeout(petUploadTimer);
            petApply().catch(() => {});
            try {
              const d = await tauriInvoke("pet_upload_paths_cmd", { paths: p.paths, uploader: curNickOf().value });
              if (d && d.ok) {
                clearTimeout(petUploadTimer);
                petUploadDone.value = true;
                petUploadTimer = setTimeout(() => {
                  petUploadDone.value = false;
                  petApply().catch(() => {});
                  if (petOverOrb && !petCopied.value && !petMenuOpen.value) {
                    petHoverTimer = setTimeout(() => { petHoverTimer = null; if (!petDropVisible()) setPetExpanded(true); }, 1500);
                  }
                }, 1800);
              } else {
                const okCount = Array.isArray(d && d.files) ? d.files.length : 0;
                const errs = Array.isArray(d && d.errors) ? d.errors : [];
                const firstErr = errs[0] && (errs[0].error || errs[0].message);
                petUploadError.value = okCount > 0
                  ? `已上传 ${okCount} 个，${errs.length || 1} 个失败${firstErr ? "：" + firstErr : ""}`
                  : (d && d.error) || "上传失败";
                clearTimeout(petUploadTimer);
                petUploadTimer = setTimeout(() => {
                  petUploadError.value = "";
                  petApply().catch(() => {});
                  if (petOverOrb && !petCopied.value && !petMenuOpen.value) {
                    petHoverTimer = setTimeout(() => { petHoverTimer = null; if (!petDropVisible()) setPetExpanded(true); }, 1500);
                  }
                }, 3500);
              }
            } catch (err) {
              // 与 ok:false 分支同口径: 错误卡带原因(invoke reject 只有异常本身可读)
              const detail = err?.message || String(err || "");
              petUploadError.value = detail ? `上传失败：${detail}` : "上传失败";
              clearTimeout(petUploadTimer);
              petUploadTimer = setTimeout(() => {
                petUploadError.value = "";
                petApply().catch(() => {});
              }, 3500);
            } finally {
              petUploading.value = false;
            }
          }).then((un) => { if (disposed) un(); else petDragUnlisten = un; }).catch((e) => diagTick("app:catch", e));
        } catch (e) { diagTick("app:catch", e); }
        try {
          listen("pet-upload-progress", (ev) => {
            const d = ev.payload || {};
            if (Number.isFinite(d.pct)) petUploadPct.value = Math.max(0, Math.min(99, Math.round(d.pct)));
          }).then((un) => { if (disposed) un(); else petProgressUnlisten = un; }).catch(() => {});
        } catch (e) { diagTick("app:catch", e); }
        try {
          listen("pet-address-copied", () => showPetCopyHint()).then((un) => { if (disposed) un(); else petCopyUnlisten = un; }).catch(() => {});
        } catch (e) { diagTick("app:catch", e); }
      })();
    }
    if (isDesktop) {
      // 悬浮码开关跨窗同步: Pet ✕ 关闭 / 主窗 CC设置切换 / 恢复入口, 三处改同一状态
      // 经 qr-float://changed 广播(emit 含自发自收, 同值回写幂等无副作用)
      listen("qr-float://changed", (e) => {
        const v = !!e.payload?.enabled;
        qrFloatEnabled.value = v;
        try { localStorage.setItem("wft-qr-float-enabled", v ? "1" : "0"); } catch (err) {}
      }).then((un) => { if (disposed) un(); else unlistenQrFloat = un; }).catch(() => {});
      // 开关状态权威值从 Rust pref 文件加载(localStorage 可能是没落盘的陈旧缓存);
      // 加载完放行 Pet 显隐(petPrefsReady), 保证"重启后仍保持关闭"且启动不闪错态
      (async () => {
        try {
          const r = await tauriInvoke("load_text_pref_cmd", { key: "qr-float-enabled" });
          if (r?.ok && (r.value === "0" || r.value === "1")) {
            qrFloatEnabled.value = r.value === "1";
            try { localStorage.setItem("wft-qr-float-enabled", r.value); } catch (err) {}
          }
        } catch (e) { diagTick("app:catch", e); }
        if (isQrPetWindow) {
          petPrefsReady = true;
          // pref 与 localStorage 不一致时, 值变化发生在 petPrefsReady=false 期间,
          // watcher 被门控吞掉 → 必须按最终值补执行一次启停(第二轮深检 P3):
          // 否则 Rust=0 时球隐藏但仍轮询 IPC; Rust=1 时球可见却无 WS/状态轮询。
          // 各函数自身幂等(petStartTimers 有 petPollTimer 守卫, startPolling 先 stop)。
          if (qrFloatEnabled.value) {
            petStartTimers(); startPolling(); refreshStatusP(); connectWsP();
          } else {
            petStopTimers(); stopPollingP(); closeWsP();
          }
          syncPetVisibility();
        }
      })();
      // Pet 窗: 恢复吸附记忆(无记忆=默认屏幕左侧中部) + 监听移窗做最近边吸附。
      // onMoved 在拖拽期间持续触发, 防抖 140ms 静默后才真正贴边 —— 拖到哪都会吸回边缘。
      if (isQrPetWindow) {
        // :has() 兜底: 老内核(Chrome<105/macOS≤12.2)不识别 body:has(.qr-pet) 的透明
        // 背景规则 → 整窗被 body 底色刷成深色方块; 类选择器全内核可用
        document.body.classList.add("pet-bg-clear");
        // [临时探针] boot = 页面启动+写通道存活; doc-over = 事件是否进了页面。
        // 与 petEnter 的 enter/expand-fire 串联可精确定位悬停断链环节
        petDiag({ fn: "boot", t: Date.now() });
        // 在场轮询 + 30s 拓扑自愈; 悬浮码一开始就是关闭态时不启动
        // (watcher 只在值变化时触发, 初值即 false 会让隐藏小窗永久轮询)
        if (qrFloatEnabled.value) petStartTimers();
        // 先监听后查询，覆盖启动竞态；后台/最小化/隐藏均恢复提醒。
        listen("main-vis://changed", (e) => {
          petMainStateVersion++;
          petApplyMainState(e.payload);
        }).then((un) => { if (disposed) { un(); return; } unlistenMainVis = un; return petSyncMainState(); }).catch(() => {});
        getCurrentWebviewWindow().onMoved(() => {
          if (petResizing) return;   // 自己 setSize/setPosition 触发的移动不重复吸附
          clearTimeout(petSnapTimer);
          petSnapTimer = setTimeout(() => { petSnapTimer = null; petSnap().catch(() => {}); }, 140);
        }).then((un) => { if (disposed) un(); else unlistenPetMoved = un; }).catch(() => {});
        // 首次落位信号: syncPetVisibility 等它再 show(防主屏默认位闪现); 2.5s 兜底
        // 放行 —— 落位迟迟不成功时宁可在默认位显示, 也不能永远不显示悬浮球
        petPlaced = new Promise((resolve) => { petPlacedResolve = resolve; });
        // 后台落位完成/2.5s 兜底后告知 Rust: 主窗 2.5s 状态轮询里的强制显示从此才放行
        petPlaced.then(() => tauriInvoke("pet_ready_cmd").catch(() => {}));
        setTimeout(() => { if (petPlacedResolve) petPlacedResolve(); }, 2500);
        (async () => {
          try {
            if (disposed) return;   // 卸载后不再做窗口几何/落盘(遍3低)
            // 先挂记忆(含 mon 显示器锚)再解析工作区, petWorkArea(true) 才找得到目标屏
            const loaded = await petLoadDock();
            if (!petDock && loaded) setPetDock(loaded);
            // 落位带重试: 锁屏/显示器休眠期间 currentMonitor 可能拿不到 → petApply 失败,
            // 窗口会停在错误坐标; 唤醒后自动重试落位自愈(最多 ~3 分钟, 成功即停)
            for (let i = 0; i < 90; i++) {
              const wa = await petWorkArea(true);
              if (wa) {
                if (!petDock) setPetDock({ edge: "left", cross: wa.h / 2 });
                const ok = await petApply();   // 尺寸在执行时从状态推导, 排队不会与悬停展开交错
                if (ok) break;
              }
              await new Promise((r) => setTimeout(r, 2000));
            }
          } finally {
            if (petPlacedResolve) { petPlacedResolve(); petPlacedResolve = null; }
          }
        })();
      }
    }
  });

  let disposed = false;
  let unlistenQrFloat = null;
  onUnmounted(() => {
    disposed = true;
    if (unlistenQrFloat) unlistenQrFloat();
    if (unlistenPetMoved) unlistenPetMoved();
    if (unlistenMainVis) unlistenMainVis();
    clearTimeout(petSnapTimer);
    clearTimeout(petHoverTimer);
    clearTimeout(petCloseTimer);
    clearTimeout(petDropLeaveTimer);
    petStopTimers();
    try { petDragUnlisten?.(); } catch (e) { diagTick("app:catch", e); }
    try { petProgressUnlisten?.(); } catch (e) { diagTick("app:catch", e); }
    try { petCopyUnlisten?.(); } catch (e) { diagTick("app:catch", e); }
    clearTimeout(petCopiedTimer);
    clearTimeout(petUploadTimer);
  });

  return {
    // 状态（模板/宿主消费）
    qrFloatEnabled, qrPetExpanded, qrPetShown, petEdge, petNotify,
    petDropActive, petUploading, petUploadPct, petUploadDone, petUploadError,
    petDropCount, petCopied, petHint, petMenuOpen,
    petActivity, markPetNotify, petSyncMainState,
    // 函数
    petDropVisible, petClick, petEnter, petLeave,
    startPetShell, petShellMove, petShellUp,
    setQrFloatEnabled, toggleQrFloatEnabled, openPetContextMenu,
    bindPetLifecycleHooks,
  };
}
