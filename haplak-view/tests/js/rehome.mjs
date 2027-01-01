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

/// A page running app.js with `conf` in its haplak-rehome meta, at `host`: the clock, timers,
/// WebSockets and HTTP requests are stand-ins. Returns the transport the script gave the client,
/// the Mover, and the questions the page has asked, for the test to answer.
function page(conf, host = "shop.example") {
  let now = 1_798_275_000_000;
  const timers = [];
  const sockets = [];
  const asked = [];
  const listeners = {};
  const on = (type, f) => { (listeners[type] ||= []).push(f); };
  const store = {};
  const notice = { hidden: true };
  const limited = { hidden: true };
  let reloads = 0;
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
  const socket = { connected: true, onMessage(f) { this.heard = f; }, isConnected() { return this.connected; }, ping() {} };
  const context = {
    window: { addEventListener: on },
    document: {
      visibilityState: "visible",
      querySelector: (s) =>
        s.includes("haplak-rehome") ? (conf ? { getAttribute: () => JSON.stringify(conf) } : null)
        : s.includes("csrf-token") ? { getAttribute: () => "csrf.sig" }
        : s === ".haplak-updated" ? notice : s === ".haplak-limited" ? limited : null,
      querySelectorAll: () => [],
      addEventListener: on,
      cookie: "",
    },
    location: { host, href: `https://${host}/products`, reload: () => { reloads += 1; } },
    sessionStorage: { getItem: (k) => store[k] ?? null, setItem: (k, v) => { store[k] = v; } },
    fetch: (url, opts) => new Promise((resolve, reject) => {
      asked.push({
        host: new URL(url).host, url, opts, body: JSON.parse(opts.body),
        say: (ready) => resolve({ ok: true, status: 200, json: async () => ({ ready }) }),
        status: (status) => resolve({ ok: false, status }),
        fail: () => reject(new TypeError("refused")),
      });
    }),
    AbortController,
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
  assert.equal(sockets.length, 0, "it connects once the app's own scripts, after this one, have run");
  listeners.DOMContentLoaded.forEach((f) => f());
  listeners.load.forEach((f) => f());
  assert.equal(sockets.length, 1, "once");
  // The page's first socket opens: it has joined, as every case below begins.
  const first = sockets.shift();
  assert.equal(first.url, `wss://${host}/live/websocket?vsn=2.0.0`, "the page's own name first");
  first.open();
  return {
    Transport: opts.transport,
    Mover: context.window.HaplakMover,
    opts,
    window: context.window,
    first,
    sockets,
    socket,
    asked,
    store,
    notice,
    limited,
    tell(event, payload = {}) { socket.heard({ topic: "haplak", event, payload }); },
    reloads: () => reloads,
    fire(type, event = {}) { (listeners[type] || []).forEach((f) => f(event)); },
    // The questions not yet taken, once the page has heard every answer given so far.
    async questions() { await new Promise(setImmediate); return asked.splice(0); },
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

const WS = "wss://shop.example/live/websocket?vsn=2.0.0";
const NOW = 1_798_275_000_000;

// After a loss: the page's own name, with the cookie, without asking; then it asks its own name
// and a fresh one, each new, each round with longer to answer, and a wait between.
{
  const { Mover } = page(SHOP);
  const m = new Mover(SHOP, "shop.example");
  assert.equal(m.straight(), "shop.example");
  assert.equal(m.protocols("shop.example"), null);
  assert.equal(m.straight(), null, "once only");
  assert.deepEqual(plain(m.round(NOW, 0.5)), { hosts: ["shop.example", "t17982750000.live.shop.example"], limit: 1000, wait: 250 });
  assert.deepEqual(plain(m.protocols("t17982750000.live.shop.example")), ["phoenix", bearer]);
  assert.deepEqual(plain(m.round(NOW, 0)), { hosts: ["shop.example", "t17982750001.live.shop.example"], limit: 2000, wait: 1000 }, "never the same name twice");
  m.round(NOW, 0);
  assert.equal(m.round(NOW, 0).limit, 8000);
  assert.equal(m.round(NOW + 59_999, 0).limit, 8000, "at most 8 s");
  assert.equal(m.round(NOW + 60_000, 0).wait, 2000, "less often after a minute");
  // Shown again, it starts afresh.
  let now = 0;
  m.waiting = () => { now += 1; };
  m.wake();
  assert.equal(now, 1);
  assert.deepEqual([m.round(NOW + 90_000, 0)].map((r) => [r.limit, r.wait]), [[1000, 0]]);
  // Once open, the next loss starts again with the page's own name.
  m.opened();
  assert.equal(m.straight(), "shop.example");
}

// What each attempt says, for the node's figures: nothing for the page's first socket; once
// one has opened and gone, why, and how many attempts since. A page that may not move says
// nothing.
{
  const { Mover } = page(SHOP);
  const m = new Mover(SHOP, "shop.example");
  m.straight();
  assert.deepEqual([m.why, m.tries], [null, 0]);
  m.opened(); m.closed(); m.straight();
  assert.deepEqual([m.why, m.tries], ["lost", 1]);
  m.round(NOW, 0);
  assert.deepEqual([m.why, m.tries], ["lost", 2]);
  m.opened();
  assert.deepEqual([m.why, m.tries], [null, 0], "once open, nothing to say");
  m.leave("stopping", ["node2.shop.example"]); m.closed(); m.straight();
  assert.deepEqual([m.why, m.tries], ["stopping", 1], "told why, the node's reason");
  m.opened(); m.leave("cannot-serve"); m.closed(); m.round(NOW, 0);
  assert.deepEqual([m.why, m.tries], ["cannot-serve", 1]);
  const still = new Mover(null, "shop.example");
  still.opened(); still.closed(); still.straight();
  assert.deepEqual([still.why, still.tries], [null, 0]);
  assert.deepEqual(plain(still.round(NOW, 0).hosts), ["shop.example"], "it asks only its own name");
}

// Sockets that keep ending soon after they open (one whose page sends more than its node allows,
// say): the first is connected again at once, and then the page waits longer each time.
{
  const { Mover } = page(SHOP);
  const m = new Mover(SHOP, "shop.example");
  let now = NOW;
  const lasts = (ms) => { m.opened(now); now += ms; m.closed(now); return m.pause(); };
  assert.deepEqual([lasts(60_000), lasts(100), lasts(100), lasts(100), lasts(9_999)], [0, 0, 1000, 2000, 4000]);
  for (let i = 0; i < 10; i++) lasts(100);
  assert.equal(m.pause(), 30_000, "at most half a minute");
  m.opened(now); m.leave("stopping", ["node2.shop.example"]); m.closed(now);
  assert.equal(m.pause(), 0, "told to leave, it goes at once");
  lasts(100); lasts(100);
  assert.equal(lasts(10_000), 0, "one that lasts is a fresh start");
}
{
  const p = page(null);
  p.first.fail();
  connect(p);
  p.sockets[0].open(); p.sockets[0].fail();
  connect(p);
  p.wait(999);
  assert.equal(p.sockets.length, 1, "not yet");
  p.wait(1);
  assert.equal(p.sockets.length, 2);
}

// Told to leave: the nodes named first, on the page's port, then it asks; a node that can't serve
// isn't tried again, but asked; told nothing, the page's name first.
{
  const { Mover } = page(SHOP);
  const m = new Mover(SHOP, "shop.example:8443");
  m.leave("stopping", ["node2.shop.example", "node1.shop.example"]);
  assert.equal(m.straight(), "node2.shop.example:8443");
  assert.equal(m.straight(), "node1.shop.example:8443");
  assert.equal(m.straight(), null);
  assert.deepEqual(plain(m.round(100, 0).hosts), ["shop.example:8443", "t1.live.shop.example:8443"]);
  m.leave("cannot-serve", undefined);
  assert.equal(m.straight(), null);
  m.leave("stopping", []);
  assert.equal(m.straight(), "shop.example:8443");
}

// Without the cluster's DNS, the page's own address and each other node's in turn.
const LAPTOP = { hosts: ["127.0.0.1:8080", "127.0.0.1:8081", "127.0.0.1:8082"], ticket: "tk.sig" };
{
  const { Mover } = page(LAPTOP, "127.0.0.1:8081");
  const m = new Mover(LAPTOP, "127.0.0.1:8081");
  const others = [0, 1, 2, 3].map(() => m.round(0, 0).hosts).map((h) => (assert.equal(h[0], "127.0.0.1:8081"), h[1]));
  assert.deepEqual(others, ["127.0.0.1:8082", "127.0.0.1:8080", "127.0.0.1:8082", "127.0.0.1:8080"]);
  assert.deepEqual([null, "tk"].map((_, i) => !!m.protocols(LAPTOP.hosts[i])), [true, false], "the ticket for those not the page's");
  m.leave("stopping", ["127.0.0.1:8082"]);
  assert.equal(m.straight(), "127.0.0.1:8082");
  // Opened at localhost, it's at the same node, which it doesn't ask again by its address. The others,
  // and not that node, get the ticket.
  for (const [port, turns] of [[8080, [8081, 8082, 8081]], [8081, [8082, 8080, 8082]], [8082, [8080, 8081, 8080]]]) {
    const l = new Mover(LAPTOP, `localhost:${port}`);
    assert.deepEqual(turns.map(() => plain(l.round(0, 0).hosts)), turns.map((t) => [`localhost:${port}`, `127.0.0.1:${t}`]));
    assert.equal(l.protocols(`localhost:${port}`), null);
    assert.ok(l.protocols(`127.0.0.1:${turns[0]}`));
  }
  // At localhost, but not at a node's port: it knows no node as its own.
  assert.deepEqual(plain(new Mover(LAPTOP, "localhost:9000").round(0, 0).hosts), ["localhost:9000", "127.0.0.1:8080"]);
  // One node: only its own.
  assert.deepEqual(plain(new Mover({ hosts: ["127.0.0.1:8080"] }, "127.0.0.1:8080").round(0, 0).hosts), ["127.0.0.1:8080"]);
}

/// A transport, with what it told the client.
function connect(p) {
  const t = new p.Transport(WS);
  t.events = [];
  t.onopen = () => t.events.push("open");
  t.onclose = (e) => t.events.push(e.code);
  return t;
}
/// A page whose socket was lost, and its next refused (its node is down): it has begun to ask.
async function lost(conf = SHOP) {
  const p = page(conf);
  p.first.fail();
  connect(p);
  p.sockets.shift().fail();
  p.socket.connected = false;
  const t = connect(p);
  assert.equal(p.sockets.length, 0, "no more sockets until a node says to come");
  p.wait(500);
  return { p, t };
}

// The page's first socket after a loss goes to its own name. Not open after half a second, it
// asks whether its node is there; with no answer in another, it gives up.
{
  const p = page(SHOP);
  const t = connect(p);
  assert.equal(p.sockets[0].url, WS);
  assert.equal(p.sockets[0].protocols, undefined, "the cookie, not a ticket");
  p.wait(499);
  assert.equal((await p.questions()).length, 0);
  p.wait(1);
  const [q] = await p.questions();
  assert.deepEqual([q.url, q.opts.method, q.opts.credentials, q.body], ["https://shop.example/live/ready", "POST", "omit", { csrf: "csrf.sig" }]);
  p.wait(500);
  assert.deepEqual(t.events, [1006]);
  assert.equal(t.readyState, 3);
  assert.equal(p.sockets[0].closed, 1000, "the stuck socket is closed");
  assert.equal(q.opts.signal.aborted, true);
}

// But if the node says to come, it's the browser holding the socket back (as Firefox does): the
// page waits on, for as long as the node is there.
{
  const p = page(SHOP);
  const t = connect(p);
  for (const ms of [500, 5000, 5000]) {
    p.wait(ms);
    const [q] = await p.questions();
    q.say("come");
    await p.questions();
  }
  assert.deepEqual([t.events, p.sockets.length, p.sockets[0].closed], [[], 1, null]);
  p.sockets[0].open();
  assert.deepEqual(t.events, ["open"]);
  p.wait(60_000);
  assert.equal((await p.questions()).length, 0, "no more questions once open");
}

// Refused, it asks its own name and a fresh one, with the ticket for that; round after round,
// until one says to come: then a socket there.
{
  const { p, t } = await lost();
  let qs = await p.questions();
  assert.deepEqual(qs.map((q) => q.host.replace(/^t\d+/, "t")), ["shop.example", "t.live.shop.example"]);
  assert.deepEqual(qs.map((q) => q.body), [{ csrf: "csrf.sig" }, { csrf: "csrf.sig", ticket: "tk.sig" }]);
  assert.deepEqual(qs.map((q) => q.opts.headers["content-type"]), ["text/plain", "text/plain"]);
  qs.forEach((q) => q.fail());
  assert.equal((await p.questions()).length, 0);
  p.wait(1249);
  assert.equal((await p.questions()).length, 0, "a second, and a random wait, later");
  p.wait(1);
  qs = await p.questions();
  assert.equal(qs.length, 2);
  // A node that's leaving, and one that says a ticket is old, aren't gone to.
  qs[0].say("away"); qs[1].say("old");
  await p.questions();
  assert.equal(p.sockets.length, 0);
  p.wait(1250);
  qs = await p.questions();
  qs[1].say("come");
  await p.questions();
  assert.equal(p.sockets[0].url, `wss://${qs[1].host}/live/websocket?vsn=2.0.0&haplak_moved=lost&haplak_tries=4`);
  assert.deepEqual(plain(p.sockets[0].protocols), ["phoenix", bearer]);
  qs[0].say("come");
  await p.questions();
  assert.equal(p.sockets.length, 1, "one socket, though both said to come");
  // It opens: messages pass, and the next loss starts with the page's own name again.
  let got = null;
  t.onmessage = (e) => { got = e.data; };
  p.sockets[0].open();
  p.sockets[0].onmessage({ data: "hello" });
  assert.deepEqual([t.events, t.readyState, t.protocol, got], [["open"], 1, "phoenix", "hello"]);
  // Closed by the client, it says so at once, rather than waiting for the far end. (It has been
  // open for a while, so the page connects again without a pause.)
  p.tick(10_000);
  t.close(1000, "heartbeat timeout");
  assert.equal(t.readyState, 3);
  p.wait(0);
  assert.deepEqual(t.events, ["open", 1000]);
  connect(p);
  assert.equal(p.sockets[1].url, WS + "&haplak_moved=lost&haplak_tries=1");
  assert.equal(p.reloads(), 0);
}

// Shown again, or back online, it asks at once; closed by the client, it stops asking.
{
  const { p, t } = await lost();
  (await p.questions()).forEach((q) => q.fail());
  await p.questions();
  p.fire("online");
  assert.equal((await p.questions()).length, 2);
  p.wait(8000);
  assert.ok((await p.questions()).length > 0, "it goes on until then");
  t.close();
  p.wait(60_000);
  assert.equal((await p.questions()).length, 0);
}

// An older node can't answer (404), but is up: the page comes to its own name, as it did before.
{
  const { p } = await lost();
  const qs = await p.questions();
  qs[1].status(404);
  await p.questions();
  assert.equal(p.sockets.length, 0);
  qs[0].status(404);
  await p.questions();
  assert.match(p.sockets[0].url, /^wss:\/\/shop\.example\//);
}

// Too old, at its own name: the page reloads, once a minute at most. After that, or with
// something typed and not sent, it offers to, and goes on asking.
const old = async (p) => { (await p.questions()).find((q) => q.host === "shop.example").say("old"); await p.questions(); };
const field = (value, form = {}) => ({ value, form, isConnected: true, closest: () => null });
{
  const { p } = await lost();
  await old(p);
  assert.deepEqual([p.reloads(), p.notice.hidden, p.store["haplak:reloaded"] !== undefined], [1, true, true]);
  p.wait(60_000);
  assert.equal((await p.questions()).length, 0, "it's going");
}
{
  const { p } = await lost();
  p.store["haplak:reloaded"] = String(NOW - 30_000);
  await old(p);
  assert.deepEqual([p.reloads(), p.notice.hidden], [0, false]);
  p.wait(1500);
  assert.equal((await p.questions()).length, 2, "it goes on asking");
}
for (const [what, value, sent, reloads] of [["typed", "vim", false, 0], ["emptied", " ", false, 1], ["sent", "vim", true, 1]]) {
  const { p } = await lost();
  const el = field(value);
  p.fire("input", { target: el });
  p.socket.connected = sent;
  p.fire("submit", { target: el.form });
  await old(p);
  assert.deepEqual([p.reloads(), p.notice.hidden], [reloads, reloads === 1], what);
}

// Its node can't serve: the page stays, says so, and asks the others over the open socket, round
// after round. It moves only to one that says to come, not to another that's limited too.
{
  const p = page(LAPTOP, "127.0.0.1:8081");
  const t = connect(p);
  p.sockets[0].open();
  p.tell("leave", { reason: "cannot-serve" });
  assert.equal(p.limited.hidden, false);
  p.wait(250);
  let qs = await p.questions();
  assert.deepEqual(qs.map((q) => q.host), ["127.0.0.1:8082"], "not its own node");
  qs[0].say("limited");
  await p.questions();
  assert.deepEqual([t.events, p.sockets.length], [["open"], 1], "it stays");
  p.wait(1250);
  qs = await p.questions();
  assert.deepEqual(qs.map((q) => q.host), ["127.0.0.1:8080"]);
  qs[0].say("come");
  await p.questions();
  assert.deepEqual([t.events, p.limited.hidden], [["open", 1006], true]);
  connect(p);
  assert.equal(p.sockets[1].url, "wss://127.0.0.1:8080/live/websocket?vsn=2.0.0&haplak_moved=cannot-serve&haplak_tries=1");
  // Limited there too, it asks its own name again, as it isn't at it.
  p.sockets[1].open();
  p.tell("leave", { reason: "cannot-serve" });
  p.wait(250);
  assert.deepEqual((await p.questions()).map((q) => q.host), ["127.0.0.1:8081", "127.0.0.1:8082"]);
}
// It says so at once, however long it was told to wait before asking, and asks only after that.
{
  const p = page(LAPTOP, "127.0.0.1:8081");
  connect(p);
  p.sockets[0].open();
  p.tell("leave", { reason: "cannot-serve", wait: 1500 });
  assert.equal(p.limited.hidden, false);
  p.wait(1499);
  assert.equal((await p.questions()).length, 0);
  p.wait(251);
  const qs = await p.questions();
  assert.equal(qs.length, 1);
  // The wait is only before the first round.
  qs[0].say("limited");
  await p.questions();
  p.wait(1250);
  assert.equal((await p.questions()).length, 1);
}
// Its node serves again: it says no more, stops asking, and a later loss is only a loss.
{
  const p = page(SHOP);
  connect(p);
  p.sockets[0].open();
  p.tell("leave", { reason: "cannot-serve" });
  p.tell("stay");
  assert.equal(p.limited.hidden, true);
  p.wait(60_000);
  assert.equal((await p.questions()).length, 0);
  p.sockets[0].fail();
  connect(p);
  assert.equal(p.sockets[1].url, WS + "&haplak_moved=lost&haplak_tries=1");
}
// Lost meanwhile, it says that it's reconnecting instead. With no node to come to, it goes to one
// that's limited, once the others have had half a second to say better.
{
  const p = page(SHOP);
  const t = connect(p);
  p.sockets[0].open();
  p.tell("leave", { reason: "cannot-serve" });
  p.sockets[0].fail();
  assert.deepEqual([t.events, p.limited.hidden], [["open", 1006], true]);
  connect(p);
  p.wait(250);
  let qs = await p.questions();
  qs[0].say("limited");
  await p.questions();
  p.wait(499);
  assert.equal(p.sockets.length, 1);
  p.wait(1);
  assert.match(p.sockets[1].url, /^wss:\/\/shop\.example\//);
  p.sockets[1].fail();
  connect(p);
  p.wait(2000);
  qs = await p.questions();
  qs[0].say("limited");
  await p.questions();
  qs[1].say("come");
  await p.questions();
  assert.match(p.sockets.at(-1).url, /^wss:\/\/t\d+\.live\.shop\.example\//, "a better one is taken at once");
}

// A page that may not move asks only its own name, and says nothing for the figures.
{
  const { p } = await lost(null);
  const qs = await p.questions();
  assert.deepEqual(qs.map((q) => q.host), ["shop.example"]);
  qs[0].say("come");
  await p.questions();
  assert.equal(p.sockets[0].url, WS);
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

// What the app's own scripts give: parameters, as they are each time the page connects, that can't
// take the place of the page's own, and uploaders.
{
  const p = page(SHOP);
  assert.deepEqual(plain(p.opts.params()), { _csrf_token: "csrf.sig", _tz: "Europe/London" });
  p.window.HaplakParams = { width: 1280, _csrf_token: "mine" };
  assert.deepEqual(plain(p.opts.params()), { width: 1280, _csrf_token: "csrf.sig", _tz: "Europe/London" });
  let n = 0;
  p.window.HaplakParams = () => ({ n: (n += 1) });
  assert.deepEqual([p.opts.params().n, p.opts.params().n], [1, 2]);
  const store = () => {};
  p.window.HaplakUploaders.Store = store;
  assert.equal(p.opts.uploaders.Store, store);
}

console.log("rehome: ok");
