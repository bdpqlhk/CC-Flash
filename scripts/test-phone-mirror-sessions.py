"""Run with python3 while npm run dev -- --port 5189 is running."""
from playwright.sync_api import sync_playwright


with sync_playwright() as pw:
    browser = pw.chromium.launch()
    page = browser.new_page()
    page.set_default_timeout(4000)
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/mirror-test", lambda route: route.fulfill(
        content_type="text/html", body='<div id="app"></div>'))
    page.goto("http://127.0.0.1:5189/mirror-test", wait_until="networkidle")
    js = page.evaluate
    js("""async () => {
      window.peers = [];
      window.stops = [];
      window.RTCPeerConnection = class {
        iceGatheringState = "complete";
        closed = 0;
        constructor() { peers.push(this); }
        emit() {
          this.stream = new MediaStream();
          this.ontrack({streams:[this.stream]});
        }
        setRemoteDescription() { this.emit(); }
        createAnswer() { return {sdp:"answer"}; }
        setLocalDescription(answer) { this.localDescription = answer; }
        close() { this.closed++; }
      };
      const devices = ["A","B"].map(serial => ({
        serial, name:serial, platform:"android", transport:"usb", status:"ready"
      }));
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {unregisterListener() {}};
      window.__TAURI_INTERNALS__ = {
        metadata:{currentWindow:{label:"main"}},
        transformCallback: fn => fn,
        async invoke(cmd, args) {
          if (args?.event === "phone-mirror://status") window.statusEvent = args.handler;
          if (cmd === "phone_mirror_scan_cmd") return {inventory:{devices,available:true}};
          if (cmd === "phone_mirror_start_cmd") {
            statusEvent({payload:{sessionId:"s"+peers.length,control:{detail:args.serial}}});
            statusEvent({payload:{sessionId:"stale",control:{detail:"stale"}}});
            if (window.delayStart) await new Promise(r => window.finishStart = r);
            if (window.failStart) throw Error("start failed");
            return {session:{serial:args.serial, sessionId:"s"+peers.length,state:"streaming"}};
          }
          if (cmd === "phone_mirror_answer_cmd" && window.failAnswer) return {ok:false};
          if (cmd === "phone_mirror_stop_cmd") {
            if (window.failStop) return {ok:false};
            stops.push(args.sessionId);
          }
          return {ok:true};
        }
      };
      const component = await import("/src/modules/PhoneMirror.vue");
      const vue = performance.getEntriesByType("resource").find(r => r.name.includes("/vue.js?"));
      const {createApp} = await import(vue.name);
      window.app = createApp(component.default);
      window.vm = app.mount("#app").$.setupState;
      window.bound = i => document.querySelector("video")?.srcObject === peers[i].stream;
    }""")
    click = lambda selector, i=0: page.locator(selector).nth(i).click()
    click(".pm-view-device")
    click(".pm-start")
    assert js("vm.session.control.detail === 'A'")
    js("vm.dotModel.x = .8")
    click(".pm-device", 1)
    assert js("!vm.session && !vm.captureStreamReady")
    click(".pm-start")
    js("peers[0].emit()")
    js("statusEvent({payload:{sessionId:'s1',state:'streaming',control:{detail:'new'}}})")
    assert js("bound(1)")
    click(".pm-device")
    assert js("bound(0) && vm.session.serial === 'A'")
    assert js("vm.session.control.detail === 'new' && vm.dotModel.x === .8")
    click(".pm-back")
    click(".pm-view-device", 1)
    assert js("bound(1) && peers.length === 2")
    js("window.failStop = true")
    click(".pm-btn.danger")
    assert js("bound(1) && !peers[1].closed && !vm.busy")
    js("window.failStop = false")
    js("() => { window.late = peers[1].ontrack; }")
    click(".pm-btn.danger")
    click(".pm-device")
    js("late({streams:[new MediaStream()]})")
    assert js("bound(0) && peers[1].closed === 1")
    click(".pm-device", 1)
    js("window.failStart = true")
    click(".pm-start")
    assert js("!vm.session && !vm.busy && peers[2].closed === 1")
    js("window.failStart = false; window.failAnswer = true")
    click(".pm-start")
    assert js("!vm.session && peers[3].closed === 1")
    click(".pm-device")
    assert js("bound(0)")
    click(".pm-device", 1)
    js("window.failAnswer = false")
    click(".pm-start")
    click(".pm-device")
    js("statusEvent({payload:{sessionId:'s5',state:'failed'}})")
    assert js("bound(0) && peers[4].closed === 1")
    js("peers[0].connectionState = 'failed'; peers[0].onconnectionstatechange()")
    assert js("!vm.session && !vm.captureStreamReady && peers[0].closed === 1")
    click(".pm-device", 1)
    click(".pm-start")
    click(".pm-device")
    click(".pm-start")
    js("window.dispatchEvent(new Event('pagehide'))")
    assert js("!vm.session && peers.every(p => p.closed === 1)")
    assert js("stops") == ["s2", "s4", "s5", "s1", "s7", "s6"]
    click(".pm-start")
    click(".pm-device", 1)
    js("window.delayStart = true")
    click(".pm-start")
    js("app.unmount(); finishStart()")
    assert js("peers.every(p => p.closed === 1)")
    assert js("stops") == ["s2", "s4", "s5", "s1", "s7", "s6", "s8", "s9"]
    assert not errors, errors
    browser.close()
    print("PhoneMirror sessions passed")
