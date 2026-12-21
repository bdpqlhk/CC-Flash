---
name: "CC Flash Public Website"
description: "A live local-network teletext terminal for direct device-to-device transfer."
world: "broadcast-programming-teletext-service"
colors:
  ink: "#090c08"
  ink-raised: "#11150f"
  ink-soft: "#171d14"
  paper: "#f2f4ee"
  muted: "#aeb7a8"
  amber: "#f2b441"
  amber-deep: "#a85a13"
  mint: "#9fe3c0"
  alert: "#ff6b5e"
  paper-muted: "#4e554a"
  paper-soft: "#5f665c"
  theme-rose: "#d96386"
  theme-mint: "#35c299"
  theme-blue: "#4f8af7"
  theme-violet: "#a78bfa"
  theme-amber: "#e59a2e"
  line: "rgba(242, 244, 238, 0.25)"
  line-strong: "rgba(242, 244, 238, 0.55)"
typography:
  display:
    fontFamily: "Silkscreen, Cubic 11, monospace"
    fontSize: "clamp(52px, 7vw, 110px)"
    fontWeight: 400
    lineHeight: 0.94
    letterSpacing: "-0.04em"
  headline:
    fontFamily: "Silkscreen, Cubic 11, monospace"
    fontSize: "clamp(40px, 5.8vw, 86px)"
    fontWeight: 400
    lineHeight: 0.98
    letterSpacing: "-0.035em"
  title:
    fontFamily: "Silkscreen, Cubic 11, monospace"
    fontSize: "clamp(24px, 2.7vw, 39px)"
    fontWeight: 400
    lineHeight: 1.15
    letterSpacing: "0em"
  body:
    fontFamily: "Cubic 11, PingFang SC, Microsoft YaHei, sans-serif"
    fontSize: "clamp(14px, 1.45vw, 18px)"
    fontWeight: 400
    lineHeight: 1.85
    letterSpacing: "0em"
  label:
    fontFamily: "Silkscreen, Cubic 11, monospace"
    fontSize: "11px"
    fontWeight: 400
    lineHeight: 1
    letterSpacing: "0.03em"
  remote-display:
    fontFamily: "Noto Sans SC Display, PingFang SC, Microsoft YaHei, sans-serif"
    fontSize: "clamp(54px, 7vw, 96px)"
    fontWeight: 800
    lineHeight: 1
    letterSpacing: "-0.04em"
  remote-code:
    fontFamily: "SFMono-Regular, SF Mono, Menlo, Consolas, monospace"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.7
    letterSpacing: "0em"
rounded:
  none: "0px"
  ring: "50%"
spacing:
  xs: "4px"
  sm: "8px"
  md: "14px"
  lg: "22px"
  xl: "34px"
  2xl: "52px"
  section: "clamp(68px, 9vw, 126px)"
components:
  action-primary:
    backgroundColor: "{colors.amber}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "0 18px"
    height: "48px"
  action-primary-hover:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "0 18px"
    height: "48px"
  action-secondary:
    backgroundColor: "transparent"
    textColor: "{colors.amber}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "0 18px"
    height: "48px"
  tele-nav-current:
    backgroundColor: "{colors.amber}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "12px 20px"
    height: "46px"
  hold-button:
    backgroundColor: "transparent"
    textColor: "{colors.alert}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "0 16px"
    height: "46px"
  live-line:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.muted}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    padding: "0 var(--gutter)"
    height: "33px"
  scan-panel:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.paper}"
    typography: "{typography.body}"
    rounded: "{rounded.none}"
    padding: "14px"
    width: "100%"
  shot-frame:
    backgroundColor: "{colors.ink-raised}"
    textColor: "{colors.paper}"
    typography: "{typography.label}"
    rounded: "{rounded.none}"
    width: "100%"
  download-row:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    rounded: "{rounded.none}"
    padding: "15px 0"
    height: "94px"
---

# Design System: CC Flash Public Website

## Overview

**Creative North Star: "The Local Signal Terminal"**

CC Flash's public site behaves like a live local-network teletext terminal: product facts are addressable pages, nearby devices sit in a visible status field, and page 168 is the terminal destination for downloads. The interface is a broadcast surface for a private network, so trust comes from seeing real nodes, real transfer events, and real product captures rather than from promotional abstraction.

The world is flat, rectilinear, and operational. Amber indexes what matters, mint confirms that the local system is alive, coral marks demonstrations or alerts, and graphite and paper switch the entire field when the message changes from signal to action. The teletext metaphor organizes content without becoming a costume: headings remain direct, body copy stays readable, and download facts remain explicit.

**Key Characteristics:**
- Graphite field with amber channel headings, mint live status, coral demo/alert labels, and paper-white body text.
- Self-hosted Silkscreen and Cubic 11; Latin display/data labels are pixel-hard while Chinese reading copy resolves through Cubic 11.
- Forty equal cells establish page geometry; one-pixel rules divide facts, two-pixel rules mark sections, and full bands invert the field.
- Real product raster captures carry the proof; demo constructs are explicitly labeled.
- Motion behaves like an updating broadcast feed, while HOLD pauses only the feed.

## Colors

The palette is a four-role signal system: amber broadcasts, mint confirms, coral flags, and graphite/paper frame content.

### Primary
- **Wire Amber** (`amber`): channel titles, page 168, key facts, active navigation, primary actions, and busy device indicators.
- **Deep Amber** (`amber-deep`): small indices and actions when the system is inverted onto paper.

### Secondary
- **Signal Mint** (`mint`): live nodes, connected/ready states, section page numbers, timestamps, and proof captions.

### Tertiary
- **Alert Coral** (`alert`): the DEMO badge, status-feed demonstration labels, and the HOLD control. It is a warning/demo signal, not a decorative third accent.

### Neutral
- **Graphite Field** (`ink`): the default page field, dark consoles, and inverted text.
- **Raised Graphite** (`ink-raised`): terminal windows and proof frames inside the black field.
- **Soft Graphite** (`ink-soft`): the reserved tonal step for quiet graphite separation.
- **Paper White** (`paper`): body text, hard structural rules, focus membership, and the download-field inversion.
- **Muted Phosphor** (`muted`): explanatory copy and secondary metadata.
- **Hairline** (`line`): default one-pixel cell divisions and metadata rules.
- **Strong Hairline** (`line-strong`): terminal-window edges and emphasized controls.

### Named Rules
**The Signal Ownership Rule.** Amber points to broadcasts, indices, and actions; mint reports liveness and positive state; coral marks demos and alerts. Never swap these jobs for visual variety.

**The Full-Field Inversion Rule.** Amber security and paper download are complete page fields, not floating cards. Their headings, rules, page numbers, and controls invert together.

## Typography

**Display Font:** Silkscreen (self-hosted; fallback Cubic 11, monospace)  
**Body Font:** Cubic 11 (self-hosted; fallback PingFang SC, Microsoft YaHei, sans-serif)  
**Label/Mono Font:** Silkscreen (self-hosted 400 and 700)

**Character:** The pairing reads simultaneously as a broadcast service and a practical local utility. Silkscreen gives page addresses, state labels, buttons, and Latin display text a fixed pixel rhythm; Cubic 11 makes Chinese copy compact and legible without abandoning the terminal voice.

### Hierarchy
- **Display** (400, `clamp(52px, 7vw, 110px)`, 0.94): the hero and final call to action; Chinese glyphs resolve from Silkscreen to Cubic 11.
- **Headline** (400, `clamp(40px, 5.8vw, 86px)`, 0.98): page titles, with the second line usually switching from amber to paper.
- **Title** (400, `clamp(24px, 2.7vw, 39px)`, 1.15): step names, specification names, and terminal-window labels at larger sizes.
- **Body** (400, `clamp(14px, 1.45vw, 18px)`, 1.85): narrative copy; supporting paragraphs commonly run 34–76 characters per line.
- **Label** (400 or 700, 11–13px, 1.0–1.45, 0.03–0.09em): page addresses, device status, metadata, captions, and actions. Functional labels never ship below 11px; 12px is the preferred floor for page chrome and proof captions.

### Named Rules
**The Two-Face Rule.** Silkscreen is the machine voice; Cubic 11 is the reading voice. Do not set long Chinese paragraphs in Silkscreen, and do not use the body family for page addresses or operational statuses.

**The Crisp Face Rule.** Keep `-webkit-font-smoothing: none` and `text-rendering: geometricPrecision`; the pixel type must stay hard instead of acquiring a soft editorial finish.

**The Eleven-Pixel Floor Rule.** Functional text never ships below 11px. Body copy starts at 14px, legal footer smallprint may use 10px, and a dense teletext label is not permission to make a control or state illegible.

## Layout

The page uses a `min(1440px, 100% - 2 * gutter)` content frame and a 40-column grid, with the gutter scaling from 16px to 32px. The sticky masthead is 82px high, followed by a 46px numbered navigation row and a 33px live feed; page sections use a 162px scroll margin so their headings stop below the terminal chrome.

Major desktop compositions are assigned as cell ranges rather than generic columns: hero 27/13, timeline 25/15, security 23/17, themes 16/24, FAQ 10/30, and downloads 15/24. Sections close with two-pixel paper rules, while one-pixel hairlines build facts, device rows, tables, and console cells. Content pages use `clamp(68px, 9vw, 126px)` vertical padding; the fact strip is four cells, and the support platform table keeps fixed operational columns.

At 960px the hero and split proof sections stack, shot frames span all 40 cells, and three steps reflow into 20-cell halves. At 620px the mast compresses, navigation becomes short page-address labels while retaining HOLD, facts become 2×2, all major proof and content blocks span the grid, and download rows become a two-column text/action composition. At 360px the mast tightens, secondary navigation entries drop, the page 168 numeral scales down, and every viewport width from 320px upward remains free of page-level horizontal scroll.

### Named Rules
**The Forty-Cell Rule.** Major placement comes from spans on the 40-column grid. Reflow by changing spans, not by nesting the page inside substitute card layouts.

**The Page Address Rule.** Page numbers are functional destinations and orienting indices: 010 HOME, 020 TRANSFER, 030 START, 040 LOCAL, 050 THEMES, 060 FAQ, and 168 DOWNLOAD. Keep their anchors, current-page state, keyboard shortcuts 1–7, and mobile short labels intact.

## Elevation & Depth

There is no lifted-surface system. Component surfaces have no box-shadow for elevation; depth comes from one-pixel and two-pixel rules, raised graphite fills, the CRT scanline overlay, and the tonal shock of whole-page inversions. The only box shadows are narrow halos around mint status dots and the moving signal packet.

The fixed CRT overlay is a four-pixel repeating horizontal scanline pattern at very low opacity, blended with the page. The security monitor's concentric rings are a network-map pattern, not a page background treatment.

### Shadow Vocabulary
- **Online Halo** (`0 0 0 3px rgba(159, 227, 192, 0.12)`): marks the live local-node dot.
- **Packet Halo** (`0 0 0 5px rgba(159, 227, 192, 0.12)`): trails the mint packet on the network map.

### Named Rules
**The Flat Field Rule.** Surfaces are flat at rest and remain flat when hovered or active. State changes through fill, text color, rules, and movement, never through elevation.

## Shapes

The form language is square and cellular. Panels, buttons, rows, consoles, screenshot frames, and full fields use zero radius. One-pixel borders define secondary structure; two-pixel borders define navigation, actions, major rules, and the console shell. Circles appear only as status dots and the signal packet. The QR image sits inside a seven-pixel paper quiet zone and uses pixel rendering.

The silhouette is always rectangular, with hierarchy created by field scale rather than by floating containers. The amber security page and paper download page are the two largest shapes in the system because they are full-width inversions.

### Named Rules
**The Square Surface Rule.** Keep usable surfaces at zero radius. A rounded rectangle is not part of this terminal world.

**The Status Exception Rule.** A 50% radius is permitted only for a live indicator or packet dot, never for a button, panel, chip, input, or card.

## Components

### Navigation
The navigation is a row of numbered teletext keys with Silkscreen labels, one-pixel separators, and amber page numbers. Hover and the current page invert the entire key to amber. At mobile width, secondary entries collapse to their `data-short` page labels; HOLD remains a separate persistent control.

### Actions
Primary actions use amber fill, ink text, a two-pixel amber role border, 18px horizontal padding, a 48px minimum height, and Silkscreen 700. Hover changes the fill to paper with stepped, non-animated color switching. Secondary actions are transparent with amber text and border, then fill amber on hover. The 3px amber focus outline is shared across links, buttons, and summaries. Address, platform, and download controls keep a minimum 44px target where they act as standalone buttons.

### Live Status And HOLD
The high-frequency feed combines a bordered coral DEMO badge, a LIVE label, a file/device message, and a mint clock. Messages rotate every 4600ms when motion is allowed. HOLD toggles to RESUME, updates `aria-pressed`, and pauses only the message feed; it does not stop page navigation or the security signal animation. Reduced-motion users receive no live-feed or clock intervals.

### Product Proof Frames
A proof frame is raised graphite inside a strong hairline, with a mint/amber window bar, the real product raster, and a compact caption bar. The timeline, service center, mobile files view, and light theme are actual product captures. The window bar names the interface, the caption identifies the platform or state, and the image itself supplies the proof.

### Scan-To-Connect Panel
The hero scan panel pairs a paper-framed QR bitmap with an amber `SCAN TO CONNECT` label, a copyable local address, and a warning that the address is illustrative. The address button is a square hairline field that inverts to paper on hover. The surrounding panel uses a one-pixel amber border rather than a filled card.

### Status Strip
The fact strip divides the width into four equal cells with muted explanatory copy and large amber figures. Cells are separated by hairlines, not gaps. At mobile width the strip becomes 2×2, preserving the figure/copy relationship.

### Download Rows
Downloads sit on the paper field with ink text and two-pixel top structure. Desktop rows use `65px / flexible / 95px / auto` columns for platform, artifact, compatibility, and action; each action is a square outlined key that inverts to ink on hover. Mobile rows become two columns: platform and artifact stack on the left while the 44px action sits on the right; long artifact names wrap rather than widening the page.

### FAQ Disclosure
Each FAQ row is a hairline-separated native `details` element. The summary uses two amber strokes to build a plus/minus indicator, and opening one answer closes the others. Long answers remain in Cubic 11 with generous line height rather than switching to terminal labels.

### Named Rules
**The Live Product Rule.** Product proof comes from real CC Flash rasters and is explicitly labeled. Demonstrations use the DEMO or ILLUSTRATIVE DATA label; they never masquerade as measured customer activity.

**The HOLD Only The Feed Rule.** HOLD pauses changing transfer copy, not the entire interface. New controls should not co-opt HOLD for navigation or decorative motion.

## Do's and Don'ts

### Do:
- **Do** use the self-hosted Silkscreen and Cubic 11 stack; let Chinese glyphs resolve naturally to Cubic 11.
- **Do** preserve the 40-cell grid, numbered page addresses, current-page navigation state, and shortcuts 1–7.
- **Do** keep signal roles fixed: amber for headlines/actions, mint for live status, coral for demo/alert.
- **Do** use real CC Flash screenshots for product proof and state their platform or interface in the frame caption.
- **Do** keep surfaces square, flat, and separated by one-pixel or two-pixel rules.
- **Do** preserve visible focus, reduced-motion behavior, status words alongside color dots, and the HOLD feed control.
- **Do** label sample addresses, devices, and security-monitor data as demonstrations.

### Don't:
- **Don't** round rectangular surfaces, add glass or blur, or make cards float above the field.
- **Don't** replace the two full-field inversions with isolated colored cards.
- **Don't** swap amber, mint, and coral roles, or signal state with color alone.
- **Don't** substitute generated dashboards or promotional mockups for the real application screens.
- **Don't** make the retro metaphor louder than the product mechanism, platform caveats, or download action.
- **Don't** continue feed rotation, packet motion, or smooth scrolling when reduced motion is requested.
- **Don't** use page numbers as serial decoration unless they also identify a real section anchor.

## Companion Surface: Desktop Sharing UI Design Draft v5

This section documents a separate design artifact, not a restyle of the public website:
`docs/design/CC-Flash-桌面共享UI设计稿-v5.html`.
The v4 artifact remains as the previous visual reference.
The public site keeps the `broadcast-programming-teletext-service` world. The desktop-sharing
design draft uses a consumer remote-workspace world so a first-time user can understand
screens, approvals, and local stop controls without decoding terminal chrome.

### World And Principles

- **World:** consumer remote-workspace presentation, informed by a white utility-product
  shell, oversized black product statements, and a blue/green signal for connection.
- **Reference boundary:** the public UU Remote site is a craft reference for layout,
  product mockup composition, rounded device cards, and sticker-like state labels. Its
  trademarks, proprietary illustrations, QR codes, and copy are not part of this system.
- **Mode:** Operate. Familiar controls, visible permissions, and local stop paths take
  priority over spectacle.

### Tokens

- **Ground:** page `#FFFFFF`, cool gray `#F6F8FB`, raised neutral `#F7F8FA`.
- **Ink:** primary `#111213`, secondary `#626873`, tertiary `#646B76`.
- **Signal:** action blue `#2563EB`, cyan `#00C8FF`, live green `#7BDC4F`,
  approval yellow `#FFD84D`, risk coral `#FF6659`.
- **Semantic text:** green text `#087A48`, yellow text `#6F4700`, coral text `#9F261F`.
- **Lines:** default `#E7E9EE`, strong `#D9DDE5`.
- **Radius:** 11px controls, 14px compact panels, 18–22px work surfaces and device frames.
- **Elevation:** subtle downward neutral shadow with blur; no decorative chromatic glow.
- **Type:** self-hosted Noto Sans SC 800 subsets back the display voice with system sans for
  controls and body copy. Display maximum is 96px (6rem). Functional text never ships below 11px.

### Components

- **Remote workspace:** persistent left navigation, page header, work area, and right-side
  contextual notes in the design-document presentation.
- **Device and session cards:** one-pixel neutral border, light neutral fill, blue current
  selection, and a text label plus status dot for every state.
- **Actions:** blue primary action, neutral secondary action, coral destructive action,
  11px minimum status labels, visible 3px blue focus ring.
- **Product proof:** laptop frame with a light application UI and an overlapping phone frame;
  all interface content is drawn from CC Flash product facts, never another product’s assets.
- **State stickers:** short labels only (“最新帧”, “LAN 直连”, “可停止”), used as nearby context,
  never as an eyebrow stacked directly above the headline.

### State And Safety Contracts

- Host states: idle, preparing, waiting for approval, negotiating, view-only,
  control requested, control granted, input active, suspended, reconnecting, ended.
- Viewer states must use the same ShareSupervisor conclusion as the host.
- Claim ticket handles first entry; HttpOnly resume Cookie handles short reconnect only.
- Viewing and control are separately authorized. Browser v5.0 does not claim a persistent
  trusted-device identity.
- Lock screen, network change, revoke, pause, and disconnect release input before showing
  recovery. Local pause and end controls remain visible throughout a session.
- The interface never presents the absence of a permission as a successful control state.
- Screenshots and mock data are illustrative; device names, addresses, codes, and timing
  values are not measured production data.

### Responsive And Accessibility

- Required widths: 1440, 1180, 768, 390, and 320.
- At 390px the hero, platform cards, product proof, tabs, notes, tables, and toolbars remain
  inside the viewport without page-level horizontal scrolling.
- At 320px the tabs may scroll within their own rail; the page itself must not.
- Keyboard focus, reduced-motion behavior, and text-plus-color state encoding are required.
