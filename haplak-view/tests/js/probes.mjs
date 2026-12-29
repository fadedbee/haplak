// The page's probes (src/app.js), run under Node.js with a stand-in socket, document and clock;
// and a check that the real Phoenix client has what the script calls. Not part of `cargo test`,
// so nobody needs Node.js to build haplak:
//
//   node haplak-view/tests/js/probes.mjs
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import assert from "node:assert/strict";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const APP_JS = readFileSync(here("../../src/app.js"), "utf8");
const PHOENIX_JS = readFileSync(here("../../static/phoenix.min.js"), "utf8");

// The real client has every method the probes call.
{
  const context = { window: {}, console, setTimeout, clearTimeout, setInterval, clearInterval };
  context.self = context.window;
  vm.runInNewContext(PHOENIX_JS, context);
  const Socket = (context.Phoenix || context.window.Phoenix).Socket;
  for (const m of ["ping", "onMessage", "heartbeatTimeout", "makeRef", "isConnected"]) {
    assert.equal(typeof Socket.prototype[m], "function", `Phoenix.Socket#${m}`);
  }
  // A heartbeat timeout acts only while one is pending, so the script marks one pending first.
  assert.match(Socket.prototype.heartbeatTimeout.toString(), /if\(this\.pendingHeartbeatRef\)/);
}

/// A page running app.js: its clock, timers, socket and events, all stand-ins.
function page() {
  let now = 1_000_000;
  const timers = [];
  const listeners = {};
  const on = (target) => (type, f) => { (listeners[`${target}:${type}`] ||= []).push(f); };
  const socket = {
    connected: true, pings: 0, timeouts: 0, heard: [], pendingHeartbeatRef: null,
    isConnected() { return this.connected; },
    ping() { this.pings += 1; return true; },
    onMessage(f) { this.heard.push(f); },
    makeRef() { return "1"; },
    heartbeatTimeout() { this.timeouts += 1; },
  };
  const document = {
    visibilityState: "visible",
    querySelector: () => null,
    querySelectorAll: () => [],
    addEventListener: on("document"),
    cookie: "",
  };
  const window = { addEventListener: on("window") };
  const context = {
    window, document, console, URL,
    location: { host: "shop.example", href: "https://shop.example/" },
    Intl: { DateTimeFormat: () => ({ resolvedOptions: () => ({ timeZone: "Europe/London" }) }) },
    Date: { now: () => now },
    setTimeout: (f, ms) => { timers.push({ at: now + ms, f }); return timers.length; },
    Phoenix: { Socket: function () {} },
    LiveView: { LiveSocket: function () { this.getSocket = () => socket; this.connect = () => {}; } },
  };
  vm.runInNewContext(APP_JS, context);
  const fire = (key, event = {}) => (listeners[key] || []).forEach((f) => f(event));
  return {
    socket,
    document,
    // Moves the clock on, running the timers due.
    wait(ms) {
      const until = now + ms;
      for (;;) {
        timers.sort((a, b) => a.at - b.at);
        const next = timers[0];
        if (!next || next.at > until) break;
        timers.shift();
        now = next.at;
        next.f();
      }
      now = until;
    },
    message() { socket.heard.forEach((f) => f({})); },
    click(selector = "[phx-click]") {
      fire("document:click", { target: { closest: (s) => (s === selector ? {} : null) } });
    },
    show() { fire("document:visibilitychange"); },
    online() { fire("window:online"); },
  };
}

// Shown again, and the node silent: a ping, then, 2 s on, the socket is closed and reopened.
{
  const p = page();
  p.show();
  assert.equal(p.socket.pings, 1);
  p.wait(1999);
  assert.equal(p.socket.timeouts, 0, "not before 2 s");
  p.wait(1);
  assert.equal(p.socket.timeouts, 1, "unanswered: reconnect");
}

// Answered (anything heard counts, an upload's reply as well as the ping's): nothing more.
{
  const p = page();
  p.online();
  p.wait(500);
  p.message();
  p.wait(5000);
  assert.deepEqual([p.socket.pings, p.socket.timeouts], [1, 0]);
}

// A click answered within 2 s isn't probed; one unanswered for 2 s is, and then reconnects.
{
  const p = page();
  p.click();
  p.wait(300);
  p.message();
  p.wait(5000);
  assert.equal(p.socket.pings, 0, "answered");
  p.click();
  p.wait(1000);
  p.click();
  p.wait(999);
  assert.equal(p.socket.pings, 0, "the oldest has waited 1999 ms");
  p.wait(1);
  assert.equal(p.socket.pings, 1, "the oldest unanswered for 2 s");
  p.wait(2000);
  assert.equal(p.socket.timeouts, 1);
}

// Clicks on what isn't live, and anything while disconnected, aren't probed; nor is a probe
// started while one is under way.
{
  const p = page();
  p.click("a");
  p.wait(5000);
  assert.equal(p.socket.pings, 0, "not a phx-click");
  p.socket.connected = false;
  p.click();
  p.show();
  p.wait(5000);
  assert.equal(p.socket.pings, 0, "disconnected");
  p.socket.connected = true;
  p.show();
  p.online();
  assert.equal(p.socket.pings, 1, "one probe at a time");
}

console.log("probes: ok");
