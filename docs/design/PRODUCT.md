# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Stack

Existing static website: plain HTML, CSS, and JavaScript under `docs/`. No build step is required for the public landing page.

## Users

Primary audience: individuals and small teams who need to move files, messages, or clipboard text between a computer, phone, tablet, or another computer on the same local network. The sender usually has the desktop app; the receiver can use a browser without installing anything.

## Product Purpose

CC Flash turns a computer or phone into a local file server. A nearby device opens the address or scans a QR code and immediately exchanges files, messages, and clipboard text. The landing page must help a first-time visitor understand that local-network transfer is the core mechanism and lead them to download the desktop or mobile app.

## Positioning

CC Flash runs the transfer service on the user's own device and uses the browser as the receiving client. Files and messages travel directly over the local network instead of passing through a cloud account, a relay server, or an internet connection.

## Operating Context

- Home, trusted office, and other private local networks.
- macOS, Windows, Linux (source build), Android, desktop browsers, mobile browsers, and iOS through Safari.
- QR code or local IP address is the normal connection path.
- The app supports both a shared timeline and direct device-to-device delivery.
- Public or semi-trusted networks may require a six-digit access token.

## Capabilities and Constraints

- Current public version is `1.3.0`, released 2026-11-27.
- Files and messages share one timeline with progress, completion, retry, and persisted history.
- Files can be uploaded by drag, click, paste, or folder and previewed in the app when the format permits.
- Nearby CC Flash nodes are discovered over UDP multicast and broadcast on the local network.
- An optional access token and one-time download tickets protect local or semi-trusted networks.
- Six color themes support light, dark, and system modes.
- Receiving devices can use a browser without installing the app.
- macOS and Windows release artifacts are currently unsigned; the landing page must disclose the first-open caveat.
- iOS has no native package at this version and uses Safari against a computer or another local node.
- Linux is available from source; there is no official prebuilt Linux package in the current release.
- A design-only v5 extension explores browser-based desktop viewing and remote control on trusted
  LAN/Tailnet paths. It is not part of the current `1.3.2` runtime and must not be presented as shipped.
- Do not invent customer counts, transfer benchmarks, awards, testimonials, cloud sync, native iOS delivery, or paid plans.

## Brand Commitments

- Product name: CC Flash.
- Domain: `ccflash.io`.
- Existing icon: transparent amber-gold circular transfer mark — two opposing arrows with a lightning bolt and Wi-Fi arcs — in `public/logo-v20261130.png`.
- Existing product world: a local signal station with graphite surfaces, amber status accents, mint online states, and monospaced operational labels.
- Voice: direct, light, and credible. Prefer concrete product behavior over superlatives.

## Evidence on Hand

- `docs/assets/screenshot-desktop.png`: desktop timeline, nearby devices, messages, and files.
- `docs/assets/screenshot-mobile.png`: mobile transfer timeline.
- `docs/assets/screenshot-mobile-files.png`: mobile file manifest.
- `docs/assets/screenshot-service.png`: local service center.
- `assets/screenshot-timeline.png`: file and message timeline detail.
- `assets/screenshot-light.png`: light theme interface.
- `assets/screenshot-hero.png`: existing promotional composition with QR code and file cards.
- `README.md`, `CHANGELOG.md`, and `src/config.js`: current feature and release facts.
- Public downloads are hosted on GitHub Releases for `bdpqlhk/CC-Flash`.

## Product Principles

1. Make the local transfer mechanism obvious before explaining secondary features.
2. Prefer proof from the real interface over abstract marketing claims.
3. Show that receiving is lightweight: one scan or address, no account, no installation.
4. Preserve trust by stating platform and signing limitations plainly.
5. Keep the product's signal-station character while making the public site easier to scan than the app itself.

## Accessibility & Inclusion

- Maintain readable contrast in both light and dark product imagery.
- Support keyboard navigation, visible focus states, semantic landmarks, and reduced-motion preferences.
- Avoid relying on color alone for status.
