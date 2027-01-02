<script setup>
import { ref, onMounted, onUnmounted, nextTick } from "vue";
import { FOOTER_TEXT } from "./config";

const props = defineProps({
  running: Boolean,
  shareUrl: String,
  qrData: String,
});
const emit = defineEmits(["close", "service", "transfer"]);

const INTRO_FAQS = [
  { q: "手机需要安装 App 吗？", a: "不用。同一局域网内扫码或输入电脑地址，浏览器即可上传、下载、聊天。Android 也可安装 APK，作为独立本机节点；安装包已修复 versionCode/versionName，可正常覆盖升级。" },
  { q: "文件会上传到外网吗？", a: "不会。服务只监听你的电脑/手机，所有传输都在局域网内，不经过第三方服务器；断外网也能用。" },
  { q: "关闭窗口后服务会停吗？", a: "不会。关窗只是收进托盘，服务继续运行；真正退出请走托盘菜单。Android 用 connectedDevice 前台服务 + Wi-Fi/CPU 锁保活，并在首次启动申请忽略电池优化；从最近任务划掉 App 会停止保活并释放锁。" },
  { q: "支持哪些平台？", a: "macOS、Windows、Android App，以及电脑/手机浏览器。Windows 安装包使用 WebView2 引导器，Windows 10/11 通常已自带运行时；iOS 暂无原生包，用 Safari 打开电脑地址即可。" },
  { q: "远程设备怎么用？", a: "远程设备是桌面版（macOS/Windows）之间的屏幕共享与远程控制：控制方发起邀请，受控方确认授权后对方才能看到画面；开启键鼠控制需要再次授权，且输入权限只在本次会话有效期内生效，可随时暂停、恢复或安全结束。局域网内直连，不提供公网中继，画面数据不做任何中转存储。共享引擎为独立能力包，使用对应功能时按提示下载（联网一次，之后离线可用）。连过的设备会自动保存，可在设备列表里本地备注重命名、一键重连。" },
  { q: "手机投屏支持哪些手机？", a: "Android 手机支持 USB 与无线两种方式；鸿蒙手机走原生投屏组件；iPhone/iPad 用无线投送，电脑端作为 AirPlay 接收器，可自定义接收名并开启四位 PIN。安装包保持轻量，鸿蒙与 iPhone 无线组件在使用对应功能时按提示下载（联网一次，之后离线可用），Android USB/无线投屏不受影响。" },
  { q: "能同时发给多台设备吗？", a: "可以。设备页/设备栏点「多选」，勾选多台后发送文本或拖入文件，会依次投递到每台设备；部分失败时草稿与未成功设备会保留，下一次发送不会重复发给已成功的设备。" },
  { q: "文件消息刷新后会丢吗？", a: "不会。上传成功的文件会记录为本机服务的文件消息（最近 200 条），刷新浏览器或重启 App 后聊天时间线仍保留；传输历史也落盘保存（桌面端重启不丢），删除文件时卡片同步消失。" },
  { q: "文件列表在哪里？", a: "桌面点房间头文件夹图标，手机 App 点底部「文件」，手机浏览器点顶部文件夹。上传的文件也会同时出现在聊天里。" },
  { q: "文件太多，列表不完整？", a: "服务端单次最多返回 5000 个文件，超过时文件面板顶部会显示提示；请清理旧文件或缩小共享目录后刷新。搜索、排序、分页都在本地完成。" },
  { q: "Android 下载/预览打不开？", a: "Android 壳内下载、PDF 预览和外链统一交给系统浏览器（ACTION_VIEW Intent），不再依赖 am 命令；若没有反应，请复制链接到浏览器打开，并确认手机允许 CC Flash 打开浏览器。" },
  { q: "能直接预览文件吗？", a: "图片、PDF、文本和音视频可在应用内预览；Office、压缩包等需下载后查看。html/svg/xml、宏文档（docm/xlsm 等）、镜像/光盘映像（iso/vhd 等）与脚本类文件为安全起见不以网页或系统默认程序打开——点「打开」会定位到所在文件夹，由你确认后再操作。" },
  { q: "设备发现不到怎么办？", a: "确认两台设备在同一局域网（不同 Wi-Fi 也可以）；CC Flash 会自动扫描本机与历史设备所在网段，点一次刷新即可触发；默认自动扫描本机所在 /16（覆盖同 LAN 不同 VLAN）与历史设备所在 /24，无需填写 CIDR。macOS 允许「本地网络」，Windows 防火墙放行 UDP 53318-53321；手机熄屏后要能被发现，请允许忽略电池优化并保持 App 后台运行。把对方收藏进地址簿后换网段也能自动找到；仍不行可在故障诊断里用 #短代码 或 IP 单播探测，查看发现日志定位是哪一步不通，或直接手动发送。" },
  { q: "共享剪贴板怎么用？", a: "桌面端默认关闭（需在 CC设置 开启）；手机 App 与浏览器默认开启——粘贴即回传；手机 App 另会把对端改动写入剪贴板。关闭时粘贴只填充输入框，不会把未发送内容写进共享槽。电脑 App 与手机 App 独立，跨 App 请用发送面板「剪贴板」投递。" },
  { q: "访问令牌可以关闭吗？", a: "可以。手机设置页可随时关闭/重新开启访问令牌，关闭前会二次确认风险；关闭后同一局域网内的设备无需配对码即可读写，公共网络不建议关闭。开启时局域网连续试码会进入 1/2/5s 延迟，轮换源地址也无法全速爆破。" },
  { q: "更新检查会提示未签名版本吗？", a: "会。未签名版本（含未签名的正式版）也会进入更新提示，弹框会明确标注可能触发 macOS Gatekeeper 或 Windows SmartScreen；是否下载由你决定。正式签名版本不会出现该提示。" },
  { q: "下载后卡片为什么置灰？分享链接里怎么有提示文案？", a: "下载与预览、打开一样会让卡片置灰，未处理过的文件一眼可辨。分享/复制出来的链接只有纯地址（开启访问令牌时为一次性票据链接），不再附带提示文案。" },
  { q: "诊断包会上传我的文件吗？", a: "不会。诊断包只包含版本、系统、脱敏配置、最近日志与 pref-pet-dbg-* 诊断文件；聊天/文件事件会从日志中移除，IP 与共享路径脱敏，不包含文件内容。" },
  { q: "访问令牌和分享链接安全吗？", a: "令牌是 6 位 CSPRNG 配对码，失败按来源 IP 退避，局域网还叠加主机级延迟（1/2/5s），限流响应带 Retry-After；分享链接一次性、10 分钟有效，文件删除或重传后立即失效，每来源限额、满额回收最早过期票；开启令牌后下载仍支持 Range 断点续传。缩略图/预览使用短时媒体令牌。" },
  { q: "设备显示「无法连接」是什么意思？", a: "本机能听到对方的发现宣告，但主动连接它的服务失败了——通常是对方开着防火墙、停在安全模式，或网络只允许单向通信。点该设备会直接说明原因，不会发起注定失败的发送；故障诊断里的发现日志能看到回拨失败的具体地址与时间。" },
  { q: "一条消息最多多长？", a: "20 万字符（按 Unicode 字符计）。聊天保留最近 200 条，并限制总字符 200 万；超出时从最旧消息开始淘汰。" },
];
const introSec = ref("feat");
const faqOpen = ref(-1);
let introSpy = null;
function toggleFaq(i) { faqOpen.value = faqOpen.value === i ? -1 : i; }
function smoothBehavior() {
  // 系统开启「减弱动态效果」时显式 behavior:"smooth" 会绕过全局 CSS, 必须降级(F3-18)
  try {
    return window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth";
  } catch (e) { return "smooth"; }
}
function introScrollTo(sec) {
  const root = document.getElementById("introOverlay");
  const el = document.getElementById("sec-" + sec);
  if (!root || !el) return;
  // 移动端头部多一行导航, 固定 56px 偏移会把小节标题藏到头部下面
  const head = document.querySelector(".intro-overlay .ihead")?.offsetHeight || 56;
  root.scrollTo({ top: Math.max(0, el.offsetTop - head - 10), behavior: smoothBehavior() });
}
function introScrollTop() {
  const root = document.getElementById("introOverlay");
  if (root) root.scrollTo({ top: 0, behavior: smoothBehavior() });
  introSec.value = "feat";
}
function startIntroSpy() {
  stopIntroSpy();
  const root = document.getElementById("introOverlay");
  if (!root || typeof IntersectionObserver === "undefined") return;
  introSpy = new IntersectionObserver((entries) => {
    for (const en of entries) if (en.isIntersecting) introSec.value = en.target.dataset.sec;
  }, { root, rootMargin: "-40% 0px -55% 0px" });
  root.querySelectorAll(".sec[data-sec]").forEach((el) => introSpy.observe(el));
}
function stopIntroSpy() { if (introSpy) { introSpy.disconnect(); introSpy = null; } }
onMounted(() => {
  document.body.style.overflow = "hidden";
  nextTick(startIntroSpy);
});
onUnmounted(() => {
  document.body.style.overflow = "";
  stopIntroSpy();
});
</script>

<template>
<div id="introOverlay" class="intro-overlay" role="dialog" aria-label="CC Flash 软件介绍">
    <!-- 粘性顶栏 -->
    <header class="ihead">
      <div class="ihead-in">
        <span class="ihead-brand" title="回到顶部" @click="introScrollTop">
          <img class="ib-lg" src="/logo-v20261130.png" alt="logo" /> CC Flash
        </span>
        <nav class="inav">
          <a href="#sec-feat" :class="{ active: introSec === 'feat' }" @click.prevent="introScrollTo('feat')">功能简介</a>
          <a href="#sec-howto" :class="{ active: introSec === 'howto' }" @click.prevent="introScrollTo('howto')">如何使用</a>
          <a href="#sec-safe" :class="{ active: introSec === 'safe' }" @click.prevent="introScrollTo('safe')">技术实现</a>
          <a href="#sec-faq" :class="{ active: introSec === 'faq' }" @click.prevent="introScrollTo('faq')">常见问题</a>
        </nav>
        <div class="ihead-act">
          <button class="btn btn-primary" @click="emit('service')">
            {{ running ? "打开服务中心" : "去启动服务" }}
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><line x1="7" y1="17" x2="17" y2="7"/><polyline points="7 7 17 7 17 17"/></svg>
          </button>
          <button class="icon-x" title="关闭 (Esc)" aria-label="关闭" @click="emit('close')">
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
          </button>
        </div>
      </div>
      <!-- 移动端/窄窗: 顶部主栏放不下的四个锚点改为可横向滑动的第二行 -->
      <nav class="inav-mobile" aria-label="介绍页章节">
        <a href="#sec-feat" :class="{ active: introSec === 'feat' }" @click.prevent="introScrollTo('feat')">功能简介</a>
        <a href="#sec-howto" :class="{ active: introSec === 'howto' }" @click.prevent="introScrollTo('howto')">如何使用</a>
        <a href="#sec-safe" :class="{ active: introSec === 'safe' }" @click.prevent="introScrollTo('safe')">技术实现</a>
        <a href="#sec-faq" :class="{ active: introSec === 'faq' }" @click.prevent="introScrollTo('faq')">常见问题</a>
      </nav>
    </header>

    <!-- Hero -->
    <section class="hero">
      <div>
        <h1>文件传过去，<br /><span class="hl">同一局域网</span> 就够了。</h1>
        <p class="lead">
          电脑启动服务，手机、平板、同事的电脑扫码即用。
          数据只在局域网流动，不上云、无账号，断外网也能传。
        </p>
        <div class="hero-cta">
          <button class="btn btn-primary" @click="emit('transfer')">
            立即开始传输
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><line x1="5" y1="12" x2="19" y2="12"/><polyline points="12 5 19 12 12 19"/></svg>
          </button>
          <button class="btn btn-ghost" title="查看使用说明" @click="introScrollTo('howto')">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" style="opacity:.85"><path d="M4 19.5A2.5 2.5 0 016.5 17H20"/><path d="M6.5 2H20v20H6.5A2.5 2.5 0 014 19.5v-15A2.5 2.5 0 016.5 2z"/></svg>
            查看使用说明
          </button>
        </div>
        <div class="hero-feats">
          <span class="feat-chip"><span class="tick">✓</span>手机免装 App</span>
          <span class="feat-chip"><span class="tick">✓</span>拖拽 / 粘贴上传</span>
          <span class="feat-chip"><span class="tick">✓</span>多台设备同时发送</span>
          <span class="feat-chip"><span class="tick">✓</span>下载 Range 续传</span>
          <span class="feat-chip"><span class="tick">✓</span>六套主题 × 明暗</span>
          <span class="feat-chip"><span class="tick">✓</span>失败不丢草稿</span>
          <span class="feat-chip"><span class="tick">✓</span>文件消息刷新不丢</span>
          <span class="feat-chip"><span class="tick">✓</span>桌面间远程互控</span>
          <span class="feat-chip"><span class="tick">✓</span>手机投屏上大屏</span>
          <span class="feat-chip"><span class="tick">✓</span>可选访问令牌</span>
          <span class="feat-chip"><span class="tick">✓</span>桌面快捷增强</span>
        </div>
      </div>
      <!-- 应用窗口示意(二维码为真实地址, 服务未启动时占位) -->
      <div class="hero-visual" aria-hidden="true">
        <div class="hv-bar">
          <i></i><i></i><i></i>
          <span class="hv-url">{{ running ? shareUrl : "http://192.168.1.5:1688" }}</span>
          <span class="hv-run"><i></i>{{ running ? "运行中" : "示例" }}</span>
        </div>
        <div class="hv-body">
          <div class="hv-qr">
            <img v-if="qrData" class="hv-qr-img" :src="qrData" alt="二维码，扫码访问本机" />
            <div v-else class="hv-qr-ph"><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="7" y="2.5" width="10" height="19" rx="2.2"/><path d="M10.5 5h3"/><circle cx="12" cy="18.2" r=".8" fill="currentColor" stroke="none"/></svg>扫码打开</div>
          </div>
          <div class="hv-files">
            <div class="hv-file">
              <span class="fi" style="background:linear-gradient(135deg,#c73d3d,#a82d2d)">PDF</span>
              <div style="min-width:0"><div class="fn">需求评审纪要.pdf</div><div class="fm">2.4 MB · 电脑 → 手机</div></div>
              <span class="fp">100%</span>
            </div>
            <div class="hv-file">
              <span class="fi" style="background:linear-gradient(135deg,#3468c9,#244f9e)">JPG</span>
              <div style="min-width:0"><div class="fn">现场照片_01.jpg</div><div class="fm">5.1 MB · 手机 → 电脑</div></div>
              <span class="fp">100%</span>
            </div>
            <div class="hv-file">
              <span class="fi" style="background:linear-gradient(135deg,#1e8449,#196f3d)">ZIP</span>
              <div style="min-width:0"><div class="fn">release-build.zip</div><div class="fm">128 MB · 传输中</div></div>
              <span class="fp" style="color:var(--accent-text)">76%</span>
            </div>
          </div>
        </div>
        <div class="hv-cap">手机扫码打开即用 · 与电脑端实时互通</div>
      </div>
    </section>

    <!-- 功能 -->
    <section class="sec" id="sec-feat" data-sec="feat">
      <h2>同一局域网，一个入口。</h2>
      <p class="lead">文件、消息、剪贴板，一个页面完成；手机浏览器打开就能用。</p>
      <div class="cards">
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 01-2 2H7l-4 4V5a2 2 0 012-2h14a2 2 0 012 2z"/></svg></div>
          <h3>文件与消息</h3>
          <p>文件和文字在同一条对话里：拖入即上传、自动生成文件卡片，支持 Markdown 与图片/PDF/音视频预览。单条消息上限 20 万字符；文件消息与传输历史都会落盘，刷新浏览器或重启 App 后仍保留；响应丢失后的重试带幂等键，不会多出重复文件/消息。共享文件统一收进文件页，排序、分页、批量删除都在；超过 5000 个文件时面板顶部会明确提示。</p>
          <div class="tags"><span class="tag">文件即消息</span><span class="tag">持久化历史</span><span class="tag">20 万字消息</span><span class="tag">Markdown</span><span class="tag">应用内预览</span><span class="tag">共享文件</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="13" height="10" rx="2"/><path d="M15 8h5a2 2 0 012 2v8a2 2 0 01-2 2h-6a2 2 0 01-2-2v-2"/><path d="M6 18h5"/><path d="M8.5 20.5 6 18l2.5-2.5"/></svg></div>
          <h3>远程设备</h3>
          <p>两台装了 CC Flash 的电脑互为远近端：一端发起「共享桌面」，另一端凭连接码或局域网发现接入，实时观看对方画面；经授权后可远程键鼠控制，输入权限只在本次会话有效期内生效，随时暂停、恢复或安全结束。连过的设备可本地备注重命名，一眼认出哪台是谁。WebRTC 端到端加密，仅支持同一局域网内直连，不提供公网中继。采集与推流引擎为独立能力包（使用对应功能时按提示下载，约 1-2MB，一次下载之后离线可用），主包保持轻量。</p>
          <div class="tags"><span class="tag">远程桌面</span><span class="tag">授权控制</span><span class="tag">设备备注</span><span class="tag">WebRTC 加密</span><span class="tag">局域网直连</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 8V6a2 2 0 012-2h16a2 2 0 012 2v12a2 2 0 01-2 2h-6"/><path d="M2 12a8 8 0 018 8"/><path d="M2 16a4 4 0 014 4"/><line x1="2" y1="20" x2="2.01" y2="20"/></svg></div>
          <h3>手机投屏</h3>
          <p>把手机画面投到电脑大屏：Android 支持 USB 与无线两种方式；鸿蒙走原生投屏组件；iPhone/iPad 无线投送，电脑端作为 AirPlay 接收器，可自定义接收名并开启四位 PIN 校验。组件按需下载：首次点击鸿蒙无线调试、iPhone 无线投屏等功能时弹确认框列出所需组件，确认后从内置组件仓库获取（联网一次，之后离线可用），Android USB/无线投屏不受影响。</p>
          <div class="tags"><span class="tag">Android USB/无线</span><span class="tag">鸿蒙投屏</span><span class="tag">iPhone AirPlay</span><span class="tag">四位 PIN</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="3" width="20" height="14" rx="2"/><line x1="8" y1="21" x2="16" y2="21"/><line x1="12" y1="17" x2="12" y2="21"/></svg></div>
          <h3>服务中心</h3>
          <p>启停服务、端口自动顺延、共享目录与磁盘余量集中管理。桌面常驻/悬浮二维码随时扫码，实时日志失败一眼可辨（错误红色、按功能模块筛选）、六套配色一键切换；可导出完整日志与脱敏诊断包。访问令牌开启后，局域网连续试码会进入主机级延迟（1/2/5s），轮换源地址也无法全速爆破。</p>
          <div class="tags"><span class="tag">服务控制</span><span class="tag">悬浮扫码</span><span class="tag">日志可读化</span><span class="tag">多主题配色</span><span class="tag">诊断包</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 00.33 1.82l.06.06a2 2 0 01-2.83 2.83l-.06-.06a1.65 1.65 0 00-1.82-.33 1.65 1.65 0 00-1 1.51V21a2 2 0 01-4 0v-.09A1.65 1.65 0 009 19.4a1.65 1.65 0 00-1.82.33l-.06.06a2 2 0 01-2.83-2.83l.06-.06a1.65 1.65 0 00.33-1.82 1.65 1.65 0 00-1.51-1H3a2 2 0 010-4h.09A1.65 1.65 0 004.6 9a1.65 1.65 0 00-.33-1.82l-.06-.06a2 2 0 012.83-2.83l.06.06a1.65 1.65 0 001.82.33H9a1.65 1.65 0 001-1.51V3a2 2 0 014 0v.09a1.65 1.65 0 001 1.51 1.65 1.65 0 001.82-.33l.06-.06a2 2 0 012.83 2.83l-.06.06a1.65 1.65 0 00-.33 1.82V9a1.65 1.65 0 001.51 1H21a2 2 0 010 4h-.09a1.65 1.65 0 00-1.51 1z"/></svg></div>
          <h3>CC设置</h3>
          <p>开机自启、托盘常驻、一键检查更新；访问令牌可随时开启/关闭，手机设置页大号展示令牌，点按即复制。关窗不关服务，手机端始终可用；顶栏「问题反馈」直达收集表单。</p>
          <div class="tags"><span class="tag">开机自启</span><span class="tag">令牌开关</span><span class="tag">令牌大号展示</span><span class="tag">检查更新</span><span class="tag">导出诊断</span><span class="tag">问题反馈</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="12" rx="2"/><line x1="8" y1="20" x2="16" y2="20"/><line x1="12" y1="16" x2="12" y2="20"/></svg></div>
          <h3>周边设备</h3>
          <p>桌面左侧是周边设备栏，手机 App 四页切换。点设备只选中目标，不再自动弹面板；列表顺序稳定（收藏置顶、在线优先，心跳刷新不跳行），设备入口实时显示当前台数；支持「多选」同时发给多台设备，多选时动作栏收起、勾选更清爽；部分失败时保留草稿和未成功设备，下一次只发失败目标。每台设备右侧可收藏或打开与它的传输历史（上下排列）；离线设备保留 1 分钟并显示「最后活跃」时间，点「附近设备」旁的 ⓘ 可查看说明；跨网段自动扫描、收藏即入地址簿持续探测；默认自动扫描本机所在 /16（覆盖同 LAN 不同 VLAN）与历史设备所在 /24；能听到但连不上的设备标为「无法连接」并拦截误发，故障诊断里有按设备的发现日志。状态实时同步，窄屏自动收起，浏览器保持简洁聊天室。</p>
          <div class="tags"><span class="tag">设备即目标</span><span class="tag">多选直发</span><span class="tag">直发回执</span><span class="tag">稳定排序</span><span class="tag">浏览器零打扰</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="7" y="2.5" width="10" height="19" rx="2.2"/><path d="M10.5 5h3"/><circle cx="12" cy="18.2" r=".8" fill="currentColor" stroke="none"/></svg></div>
          <h3>手机APP</h3>
          <p>发送 / 设备 / 文件三个内容页 + 独立设置页统一为信号台风格：等宽读数、刻度雷达盘、设备信号行与进度条。设置页可停止/启动/重启本机服务；Wi-Fi/CPU 锁 + 忽略电池优化，熄屏后仍可被找到；从最近任务划掉 App 会停止后台保活并释放锁。下载、预览与外链交给系统浏览器（Intent），不再依赖 shell 命令。</p>
          <div class="tags"><span class="tag">四页导航</span><span class="tag">多选发送</span><span class="tag">熄屏保活</span><span class="tag">本机节点</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="2" width="6" height="12" rx="3"/><path d="M5 11a7 7 0 0 0 14 0"/><line x1="12" y1="18" x2="12" y2="22"/><line x1="8" y1="22" x2="16" y2="22"/></svg></div>
          <h3>语音输入与识别</h3>
          <p>桌面 App 输入框右侧的麦克风：点击开始、再点结束，边说边出字（讯飞实时语音转写，中英混说，实时上屏）——识别经官方云端代理完成，开箱即用、无需配置。对图片文件右键 / 长按，若图里带二维码会自动出现「识别图中二维码」，点一下内容即复制——分享链接、Wi-Fi 密码不用再手抄。手机浏览器的输入框还有扫码入口，扫码即连。</p>
          <div class="tags"><span class="tag">语音转文字</span><span class="tag">实时上屏</span><span class="tag">识别图中二维码</span><span class="tag">一键复制</span><span class="tag">扫码即连</span></div>
        </div>
        <div class="card">
          <div class="cico"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 012 2v14a2 2 0 01-2 2H6a2 2 0 01-2-2V6a2 2 0 012-2h2"/><path d="M9 12h6"/><path d="M9 16h4"/></svg></div>
          <h3>共享剪贴板</h3>
          <p><b>桌面端默认关闭</b>（CC设置 开启）；<b>手机 App 与浏览器默认开启</b>——粘贴即回传、对端改动即写入。关闭时粘贴只填充输入框，不会把未发送内容写进共享槽。电脑 App 与手机 App 独立，跨 App 请用发送面板「剪贴板」投递。</p>
          <div class="tags"><span class="tag">桌面默认关</span><span class="tag">手机/浏览器默认开</span><span class="tag">跨 App 用发送面板</span></div>
        </div>
      </div>
      <div class="intro-quick" aria-label="桌面快捷增强">
        <div class="iq"><span class="iq-no">01</span><b>文件搜索</b><span>文件名/上传者即时过滤，匹配计数与空态清晰。</span></div>
        <div class="iq"><span class="iq-no">02</span><b>托盘复制地址</b><span>不打开主窗，一键复制完整访问 URL。</span></div>
        <div class="iq"><span class="iq-no">03</span><b>悬浮球快捷</b><span>拖文件直接进共享；右键仅保留打开文件夹 / 复制地址。</span></div>
        <div class="iq"><span class="iq-no">04</span><b>诊断与日志</b><span>诊断包默认脱敏；完整 .log 一键导出。</span></div>
        <div class="iq"><span class="iq-no">05</span><b>品牌区直达官网</b><span>点击左上角 Logo + CC Flash，系统浏览器打开官网。</span></div>
        <div class="iq"><span class="iq-no">06</span><b>下载置灰 · 纯链接分享</b><span>下载后卡片置灰；分享/复制只有纯地址，开启令牌时为一次性票据链接。</span></div>
      </div>
    </section>

    <!-- 如何使用 -->
    <section class="sec" id="sec-howto" data-sec="howto">
      <h2>三步，把内容交给对方。</h2>
      <p class="lead">无需配置网络、无需注册账号，装好即用。</p>
      <div class="steps">
        <div class="step">
          <div class="no">01</div>
          <h3>电脑启动服务</h3>
          <p>打开 CC Flash，点「启动服务」。默认端口 <code>1688</code>，被占用自动顺延。</p>
        </div>
        <div class="step">
          <div class="no">02</div>
          <h3>扫码或输地址</h3>
          <p>手机连同一局域网，扫码或输入 <code>http://电脑IP:端口</code>，立即进入共享页。</p>
        </div>
        <div class="step">
          <div class="no">03</div>
          <h3>直接开始互传</h3>
          <p>拖文件或发消息；在设备栏/设备页选中目标即可直发，支持多选同时发多台。文件会同时进入对方共享目录与聊天并持久化，电脑关窗/手机熄屏服务也不停。</p>
        </div>
      </div>
    </section>

    <!-- 技术实现 / 可靠性 -->
    <section class="sec" id="sec-safe" data-sec="safe">
      <h2>传得快，也要传得安心。</h2>
      <p class="lead">传输边界清清楚楚：数据只在你的路由器内部流动，电脑在哪里，数据就到哪里。</p>
      <div class="points">
        <div class="pt">
          <div class="pico"><svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/></svg></div>
          <h3>数据只在局域网</h3>
          <p>服务只在局域网直达，不上云、不注册，断外网可用。可选 6 位访问令牌，连续试码按来源指数退避、轮换地址也追不上；分享链接是一次性票据，轮换令牌即全部作废。设备发现有持久化身份绑定、来源配额与限流上限；网段扫描只响应本机操作，伪造的宣告无法借本机去探测内网。</p>
        </div>
        <div class="pt">
          <div class="pico"><svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg></div>
          <h3>大文件不占内存</h3>
          <p>上传是单请求整文件直传、下载按 Range 流式读取，再大的文件也不整载入内存。上传失败自动回滚半截文件、同名自动顺延不覆盖；下载支持断点续传（浏览器/壳内均按 Range 续传）；手机切后台、电脑关窗口，正在传的这单不受影响。</p>
        </div>
        <div class="pt">
          <div class="pico"><svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="7" width="20" height="14" rx="2"/><path d="M16 21V5a2 2 0 00-2-2h-4a2 2 0 00-2 2v16"/></svg></div>
          <h3>服务常驻不断</h3>
          <p>关窗进托盘，服务继续运行；Android 使用 connectedDevice 前台服务 + Wi-Fi/CPU 锁，熄屏后仍可被发现；从最近任务划掉 App 会停止保活并释放锁；开机自启可手动开启。</p>
        </div>
        <div class="pt">
          <div class="pico"><svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="2" width="14" height="20" rx="2"/><line x1="12" y1="18" x2="12.01" y2="18"/></svg></div>
          <h3>多端覆盖</h3>
          <p>macOS、Windows、Android App，外加电脑与手机浏览器。Windows 安装包使用 WebView2 引导器（Win10/11 通常已自带）；iOS 没有原生包，用 Safari 打开电脑地址即可。</p>
        </div>
      </div>
    </section>

    <!-- 常见问题 -->
    <section class="sec" id="sec-faq" data-sec="faq">
      <h2>常见问题，一次说清。</h2>
      <div class="faq">
        <div v-for="(f, i) in INTRO_FAQS" :key="i" class="faq-item" :class="{ open: faqOpen === i }">
          <button class="faq-q" @click="toggleFaq(i)">{{ f.q }}<span class="pm">+</span></button>
          <div class="faq-a" :style="{ maxHeight: faqOpen === i ? '900px' : '0' }"><p>{{ f.a }}</p></div>
        </div>
      </div>
    </section>

    <!-- 页脚: 品牌左 + 版权右 单行(跳转链接已按需求移除) -->
    <footer class="ifoot">
      <div class="ifoot-in">
        <div class="ifoot-brand">
          <img class="ib-lg" src="/logo-v20261130.png" alt="logo" /> CC Flash
        </div>
        <div class="ifoot-copy">CC Flash（曹操是快😂）—— 局域网文件互传工具 · {{ FOOTER_TEXT }}</div>
      </div>
    </footer>
    </div>
</template>
