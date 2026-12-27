// Moving a page to another node (src/app.js's Mover and transport), under Node.js with a
// stand-in clock, document and WebSocket; and a check that the real Phoenix client uses a
// transport as the script expects. Not part of `cargo test`, so nobody needs Node.js to build
// haplak:
//
//   node haplak-view/tests/js/rehome.mjs
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import assert from "node:assert/strict";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const APP_JS = readFileSync(here("../../src/app.js"), "utf8");
const PHOENIX_JS = readFileSync(here("../../static/phoenix.min.js"), "utf8");

// The real client makes its WebSocket with `new transport(url, protocols)`, and while closing
// waits for the transport's readyState to say closed (which the script's says at once).
{
  const Socket = (() => {
    const context = { window: {}, console, setTimeout, clearTimeout, setInterval, clearInterval };
    context.self = context.window;
    vm.runInNewContext(PHOENIX_JS, context);
    return (context.Phoenix || context.window.Phoenix).Socket;
  })();
  assert.match(Socket.prototype.connect.toString() + Socket.toString(), /new this\.transport\(this\.endPointURL\(\),\w\)/);
  assert.match(Socket.prototype.waitForSocketClosed.toString(), /readyState===\w+\.closed/);
}

/// A page running app.js with `conf` in its haplak-rehome meta, at `host`: the clock, timers and
/// WebSockets are stand-ins. Returns the transport the script gave the client, and the Mover.
function page(conf, host = "shop.example") {
  let now = 1_798_275_000_000;
  const timers = [];
  const sockets = [];
  class WebSocket {
    constructor(url, protocols) {
      this.url = url; this.protocols = protocols; this.readyState = 0; this.bufferedAmount = 0; this.closed = null;
      sockets.push(this);
    }
    open() { this.readyState = 1; this.protocol = this.protocols ? "phoenix" : ""; this.onopen && this.onopen({}); }
    fail() { this.readyState = 3; this.onclose && this.onclose({ code: 1006 }); }
    close(code) { this.closed = code || 1000; }
    send() {}
  }
  let opts = null;
  const socket = { onMessage(f) { this.heard = f; }, isConnected: () => true };
  const context = {
    window: { addEventListener() {} },
    document: {
      querySelector: (s) => (s.includes("haplak-rehome") && conf ? { getAttribute: () => JSON.stringify(conf) } : null),
      querySelectorAll: () => [],
      addEventListener() {},
      cookie: "",
    },
    location: { host, href: `https://${host}/products` },
    console, URL, btoa, WebSocket,
    Event: class { constructor(type) { this.type = type; } },
    Intl: { DateTimeFormat: () => ({ resolvedOptions: () => ({ timeZone: "Europe/London" }) }) },
    Date: { now: () => now },
    Math: Object.assign(Object.create(Math), { random: () => 0.5 }),
    setTimeout: (f, ms) => { timers.push({ at: now + ms, f }); return timers.length; },
    clearTimeout: (n) => { if (timers[n - 1]) timers[n - 1].f = () => {}; },
    Phoenix: { Socket: function () {} },
    // Connecting makes a transport at once, as the real client does.
    LiveView: { LiveSocket: function (_url, _socket, o) { opts = o; this.getSocket = () => socket; this.connect = () => { if (o.transport) new o.transport("wss://" + host + "/live/websocket?vsn=2.0.0"); }; } },
  };
  vm.runInNewContext(APP_JS, context);
  // The page's first socket opens: it has joined, as every case below begins.
  if (sockets.length) {
    assert.equal(sockets[0].url, `wss://${host}/live/websocket?vsn=2.0.0`, "the page's own name first");
    sockets[0].open();
    sockets.length = 0;
  }
  return {
    Transport: opts.transport,
    Mover: context.window.HaplakMover,
    sockets,
    socket,
    wait(ms) {
      const until = now + ms;
      for (;;) {
        const due = timers.filter((t) => t.at <= until).sort((a, b) => a.at - b.at)[0];
        if (!due) break;
        timers.splice(timers.indexOf(due), 1, { at: Infinity, f: () => {} });
        now = due.at;
        due.f();
      }
      now = until;
    },
    tick(ms) { now += ms; },
  };
}

// Objects made in the page's realm, comparable with this one's.
const plain = (x) => JSON.parse(JSON.stringify(x));

const SHOP = { live: "live.shop.example", ticket: "tk.sig" };
const bearer = "base64url.bearer.phx." + Buffer.from("tk.sig").toString("base64url");

// Without the meta, the client keeps its own WebSocket.
assert.equal(page(null).Transport, undefined);

// After a loss: the page's own name, with the cookie; then fresh names, each new, with the
// ticket; each with longer to open, and a random wait.
{
  const { Mover } = page(SHOP);
  const m = new Mover(SHOP, "shop.example");
  const t = 1_798_275_000_000;
  assert.deepEqual(plain(m.next(t, 0.5)), { host: "shop.example", why: null, tries: 0, protocols: null, timeout: 1000, delay: 0 });
  m.failed();
  assert.deepEqual(plain(m.next(t + 1000, 0.5)), { host: "t17982750010.live.shop.example", why: null, tries: 0, protocols: ["phoenix", bearer], timeout: 2000, delay: 250 });
  m.failed();
  assert.equal(m.next(t + 1000, 0).host, "t17982750011.live.shop.example", "never the same name twice");
  m.failed(); m.failed();
  assert.equal(m.next(t + 9000, 0).timeout, 8000, "at most 8 s");
  // Once open, the next loss starts again with the page's own name.
  m.opened();
  assert.deepEqual(plain(m.next(t + 20000, 0.9)), { host: "shop.example", why: null, tries: 0, protocols: null, timeout: 1000, delay: 0 });
}

// What each attempt says, for the node's figures: nothing for the page's first socket; once
// one has opened and gone, why, and how many attempts since.
{
  const { Mover } = page(SHOP);
  const m = new Mover(SHOP, "shop.example");
  const said = (now) => { const c = m.next(now, 0); return [c.why, c.tries]; };
  assert.deepEqual(said(0), [null, 0]);
  m.opened(); m.closed();
  assert.deepEqual(said(100), ["lost", 1]);
  m.failed();
  assert.deepEqual(said(200), ["lost", 2]);
  m.opened();
  assert.deepEqual(said(300), [null, 0], "once open, nothing to say");
  m.opened(); m.leave("stopping", ["node2.shop.example"]); m.closed();
  assert.deepEqual(said(400), ["stopping", 1], "told why, the node's reason");
  m.opened(); m.leave("cannot-serve"); m.closed();
  assert.deepEqual(said(500), ["cannot-serve", 1]);
}

// Told to leave: the nodes named first, on the page's port, then fresh names; a node that
// can't serve isn't asked again by the page's name; told nothing, the page's name first.
{
  const { Mover } = page(SHOP);
  const m = new Mover(SHOP, "shop.example:8443");
  m.leave("stopping", ["node2.shop.example", "node1.shop.example"]);
  assert.equal(m.next(0, 0).host, "node2.shop.example:8443");
  m.failed();
  assert.equal(m.next(0, 0).host, "node1.shop.example:8443");
  m.failed();
  assert.equal(m.next(100, 0).host, "t1.live.shop.example:8443");
  m.leave("cannot-serve", undefined);
  assert.equal(m.next(200, 0).host, "t2.live.shop.example:8443");
  m.leave("stopping", []);
  assert.equal(m.next(300, 0).host, "shop.example:8443");
}

// Without the cluster's DNS, each node's address in turn, the ticket for those not the page's.
{
  const laptop = { hosts: ["127.0.0.1:8080", "127.0.0.1:8081", "127.0.0.1:8082"], ticket: "tk.sig" };
  const { Mover } = page(laptop, "127.0.0.1:8080");
  const m = new Mover(laptop, "127.0.0.1:8080");
  const hosts = [m.next(0, 0), m.next(0, 0), m.next(0, 0), m.next(0, 0)];
  assert.deepEqual(hosts.map((c) => c.host), ["127.0.0.1:8080", "127.0.0.1:8081", "127.0.0.1:8082", "127.0.0.1:8080"], "the page's own, then the others");
  assert.deepEqual(hosts.map((c) => !!c.protocols), [false, true, true, false]);
  // Told to leave, to the nodes named, by address.
  m.leave("stopping", ["127.0.0.1:8082"]);
  assert.equal(m.next(0, 0).host, "127.0.0.1:8082");
}

// The transport: the page's own name first; not open within 1 s, it gives up (the client is
// told it closed) and the next goes to a fresh name, with the ticket, after its random wait.
{
  const p = page(SHOP);
  const events = [];
  const first = new p.Transport("wss://shop.example/live/websocket?vsn=2.0.0");
  first.onclose = (e) => events.push(["close", e.code]);
  first.onerror = () => events.push(["error"]);
  assert.equal(p.sockets[0].url, "wss://shop.example/live/websocket?vsn=2.0.0");
  assert.equal(p.sockets[0].protocols, undefined, "the cookie, not a ticket");
  p.wait(999);
  assert.deepEqual(events, []);
  p.wait(1);
  assert.deepEqual(events, [["error"], ["close", 1006]]);
  assert.equal(first.readyState, 3);
  assert.equal(p.sockets[0].closed, 1000, "the stuck socket is closed");
  const second = new p.Transport("wss://shop.example/live/websocket?vsn=2.0.0");
  assert.equal(p.sockets.length, 1, "not before its random wait");
  p.wait(250);
  assert.match(p.sockets[1].url, /^wss:\/\/t\d+\.live\.shop\.example\/live\/websocket\?vsn=2\.0\.0$/);
  assert.deepEqual(plain(p.sockets[1].protocols), ["phoenix", bearer]);
  // It opens: messages pass, and the next loss starts with the page's own name again.
  let opened = false, got = null;
  second.onopen = () => { opened = true; };
  second.onmessage = (e) => { got = e.data; };
  p.sockets[1].open();
  p.sockets[1].onmessage({ data: "hello" });
  assert.deepEqual([opened, second.readyState, second.protocol, got], [true, 1, "phoenix", "hello"]);
  p.wait(10000);
  assert.equal(opened, true, "no time limit once open");
  // Closed by the client, it says so at once, rather than waiting for the far end.
  let closed = null;
  second.onclose = (e) => { closed = e.code; };
  second.close(1000, "heartbeat timeout");
  assert.equal(second.readyState, 3);
  p.wait(0);
  assert.equal(closed, 1000);
  const third = new p.Transport("wss://shop.example/live/websocket?vsn=2.0.0");
  assert.equal(p.sockets[2].url, "wss://shop.example/live/websocket?vsn=2.0.0&haplak_moved=lost&haplak_tries=1", "why it's back, for the node's figures");
  // Refused at once (a crash): the client is told, and the next goes elsewhere.
  let refused = null;
  third.onclose = (e) => { refused = e.code; };
  p.sockets[2].fail();
  assert.equal(refused, 1006);
  new p.Transport("wss://shop.example/live/websocket?vsn=2.0.0");
  p.wait(500);
  assert.match(p.sockets[3].url, /t\d+\.live\.shop\.example.*haplak_tries=2$/);
}

// haplak's messages: told to leave, with where; and a new ticket.
{
  const p = page(SHOP);
  p.socket.heard({ topic: "haplak", event: "ticket", payload: { ticket: "new.sig" } });
  p.socket.heard({ topic: "haplak", event: "leave", payload: { reason: "stopping", go: ["node1.shop.example"] } });
  new p.Transport("wss://shop.example/live/websocket?vsn=2.0.0");
  assert.equal(p.sockets[0].url, "wss://node1.shop.example/live/websocket?vsn=2.0.0&haplak_moved=stopping&haplak_tries=1");
  assert.deepEqual(plain(p.sockets[0].protocols), ["phoenix", "base64url.bearer.phx." + Buffer.from("new.sig").toString("base64url")]);
}

console.log("rehome: ok");
