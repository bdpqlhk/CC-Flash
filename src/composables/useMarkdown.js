// 聊天 Markdown 渲染 composable: 从 App.vue 抽出的纯函数域(零状态依赖)。

/* 聊天文本链接化: 先转义防 XSS, 再把 URL 包成可点击链接(桌面走系统浏览器) */
function escHtml(s) {
  // 剔除占位/控制字符: 用户消息里的字面 \u0000-\u0002 会与内部占位符机制冲突,
  // 造成合法标签错位还原(12-27 深检 P4 转正修复)。
  s = String(s).replace(/[\u0000-\u0002]/g, "");
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}
/* 轻量 Markdown(行内): 行内代码 / [文字](链接) / 裸链接 / 粗体 / 斜体 / 删除线。
   输入已整体转义, 这里只把匹配片段换成自己生成的标签, 内容无法注入 HTML。 */
function mdInline(s) {
  const stash = [];
  const keep = (html) => { stash.push(html); return `\u0000${stash.length - 1}\u0000`; };
  s = s.replace(/`([^`\n]+)`/g, (m0, c) => keep(`<code class="chat-inline">${c}</code>`));
  s = s.replace(/\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)/g,
    (m0, t, u) => keep(`<span class="chat-link" data-url="${u}" title="点击跳转到浏览器">${t}</span>`));
  s = s.replace(/(https?:\/\/[^\s<>\u0000]+)/gi,
    (u) => `<span class="chat-link" data-url="${u}" title="点击跳转到浏览器">${u}</span>`);
  s = s.replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>");
  s = s.replace(/(^|[^*\w])\*([^*\n]+)\*/g, "$1<em>$2</em>");
  s = s.replace(/~~([^~\n]+)~~/g, "<del>$1</del>");
  return s.replace(/\u0000(\d+)\u0000/g, (m0, i) => stash[Number(i)]);
}
/* 轻量 Markdown(块级): 围栏代码块 / 标题 / 无序·有序列表 / 引用 / 分割线。
   块级占位符用 \u0001 包裹, 避免与 mdInline 的 \u0000 占位符互相覆盖。 */
function mdChat(raw) {
  let s = escHtml(String(raw));
  const stash = [];
  const keep = (html) => { stash.push(html); return `\u0001${stash.length - 1}\u0001`; };
  // 围栏代码块先摘出来: 内容里的 * # - 等不能被后续规则误伤
  s = s.replace(/```[\w+-]*\r?\n?([\s\S]*?)```/g,
    (m0, code) => keep(`<pre class="chat-code"><code>${code.replace(/\n+$/, "")}</code></pre>`));

  const out = [];
  let para = [];
  let list = null;
  let quote = null;
  const flushPara = () => {
    if (!para.length) return;
    out.push(`<div class="chat-p">${para.map(mdInline).join("<br>")}</div>`);
    para = [];
  };
  const flushList = () => {
    if (!list) return;
    out.push(`<${list.tag} class="chat-list">${list.items.map(i => `<li>${mdInline(i)}</li>`).join("")}</${list.tag}>`);
    list = null;
  };
  const flushQuote = () => {
    if (!quote) return;
    out.push(`<blockquote class="chat-md-quote">${quote.map(mdInline).join("<br>")}</blockquote>`);
    quote = null;
  };
  const flushAll = () => { flushPara(); flushList(); flushQuote(); };

  for (const line of s.split(/\r?\n/)) {
    if (/^\u0001\d+\u0001$/.test(line.trim())) { flushAll(); out.push(line.trim()); continue; }
    const h = line.match(/^\s*(#{1,6})\s+(.*)$/);
    if (h) { flushAll(); out.push(`<div class="chat-h${h[1].length}">${mdInline(h[2])}</div>`); continue; }
    if (/^\s*([-*_])\s*(?:\1\s*){2,}$/.test(line)) { flushAll(); out.push('<hr class="chat-hr">'); continue; }
    const q = line.match(/^\s*(?:>|&gt;)\s?(.*)$/);   // escHtml 已把 > 转成 &gt;
    if (q) { flushPara(); flushList(); if (!quote) quote = []; quote.push(q[1]); continue; }
    const ul = line.match(/^\s*[-*+]\s+(.*)$/);
    if (ul) {
      flushPara(); flushQuote();
      if (list && list.tag !== "ul") flushList();
      if (!list) list = { tag: "ul", items: [] };
      list.items.push(ul[1]);
      continue;
    }
    const ol = line.match(/^\s*\d+[.)]\s+(.*)$/);
    if (ol) {
      flushPara(); flushQuote();
      if (list && list.tag !== "ol") flushList();
      if (!list) list = { tag: "ol", items: [] };
      list.items.push(ol[1]);
      continue;
    }
    if (!line.trim()) { flushAll(); continue; }
    flushList(); flushQuote(); para.push(line);
  }
  flushAll();
  return out.join("").replace(/\u0001(\d+)\u0001/g, (m0, i) => stash[Number(i)]);
}
/* 引用块与正文一起进 v-html: 引用内容同样转义, 只保留一行, 防止长引用撑爆气泡 */
function renderQuote(q) {
  if (!q || !q.message) return "";
  const nick = escHtml(String(q.nickname || ""));
  const text = escHtml(String(q.message)).replace(/\s*\n\s*/g, " ");
  const ext = q.external ? '<em class="tx-quote-ext">外部引用</em>' : "";
  return `<div class="tx-quote"><b>${nick}</b>${ext}<span>${text}</span></div>`;
}

export function useMarkdown() {
  /* 消息 HTML 按 id 缓存: 消息 id 单调且不复用, 内容不可编辑。没有缓存时
     每来一条新消息/每轮轮询都会把最近 200 条全部重新跑一遍 Markdown,
     iOS 上会明显卡顿(尤其滚动时同时触发布局)。 */
  const chatHtmlCache = new Map();
  function chatHtml(m) {
    // id + timestamp + 引用摘要: 原消息被删除后服务端会清空 quote，
    // 只用 id:timestamp 会让被删正文继续显示在引用气泡里(删除语义被缓存绕过)。
    const qk = m.quote
      ? `${m.quote.id}:${String(m.quote.nickname || "").length}:${String(m.quote.message || "").length}:${m.quote.external ? 1 : 0}`
      : "0";
    const key = `${m.id}:${m.timestamp}:${qk}`;
    let h = chatHtmlCache.get(key);
    if (h === undefined) {
      h = renderQuote(m.quote) + mdChat(m.message);
      if (chatHtmlCache.size > 400) chatHtmlCache.clear();
      chatHtmlCache.set(key, h);
    }
    return h;
  }
  return { escHtml, mdInline, mdChat, renderQuote, chatHtml, chatHtmlCache };
}
