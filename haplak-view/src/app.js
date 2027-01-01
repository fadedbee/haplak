(function () {
  var meta = document.querySelector("meta[name='csrf-token']");
  var tz = "";
  try { tz = Intl.DateTimeFormat().resolvedOptions().timeZone || ""; } catch (e) {}
  if (tz) { document.cookie = "haplak_tz=" + encodeURIComponent(tz) + "; Path=/; Max-Age=31536000; SameSite=Lax"; }
  // The app's hooks: its own scripts add to this, before or after this one runs.
  var hooks = window.HaplakHooks = window.HaplakHooks || {};
  // Its uploaders, for files that go straight to somewhere else, likewise.
  var uploaders = window.HaplakUploaders = window.HaplakUploaders || {};
  // Each join names the page's scripts and stylesheets; if the node's differ (it was rebuilt or
  // upgraded since the page was drawn), it says so, and the page offers a reload rather than
  // reloading, which would lose anything typed but not sent.
  document.querySelectorAll("script[src], link[rel~='stylesheet'][href]").forEach(function (el) { el.setAttribute("phx-track-static", ""); });
  function offerReload() {
    var notice = document.querySelector(".haplak-updated");
    if (notice) { notice.hidden = false; }
  }
  window.addEventListener("phx:haplak:stale", offerReload);
  document.addEventListener("click", function (e) {
    if (e.target.closest && e.target.closest(".haplak-updated button")) { window.location.reload(); }
  });
  // The page's node can't serve (it has no majority, say). There may be no node that can, so the
  // page stays, says that changes can't be saved, and asks the others until one can take it: from
  // `wait` ms on, which differs from page to page, so that they don't all ask at once.
  function limited(on, wait) {
    var notice = document.querySelector(".haplak-limited"), before = moving.limited;
    if (notice) { notice.hidden = !on; }
    moving.limited = on;
    if (on && !before && moving.here) { moving.here.look(wait); }
  }
  // The reconnecting notice's text, for view.css to draw in place of a "Served by" line.
  var reconnecting = document.querySelector(".haplak-reconnecting");
  if (reconnecting) { document.documentElement.style.setProperty("--haplak-reconnecting", JSON.stringify(reconnecting.textContent)); }
  // Firefox closes the socket as soon as a page is being left, for a reload or a link, which isn't
  // losing its node: view.css says nothing of reconnecting meanwhile. (If the page stays after
  // all, as when the link was to a download, that lasts five seconds.)
  window.addEventListener("beforeunload", function () {
    var root = document.documentElement;
    root.setAttribute("data-haplak-leaving", "");
    setTimeout(function () { root.removeAttribute("data-haplak-leaving"); }, 5000);
  });
  // Connecting again. When the node has gone, the next socket tries the page's own name (enough
  // after a crash: the browser goes on to its next address when refused); a page told to leave
  // tries the nodes it was told to go to instead. If those fail, the page asks, over plain HTTP,
  // until a node says to come, and opens a socket only there: a socket's failure says nothing of
  // why, and Firefox makes each new one after a failure wait, for up to a minute, whatever page
  // asks for it. Each time, it asks its own name, and one other: a name never asked for,
  // t<tenths of a second>.live.<zone>, which no browser or resolver can hold an old answer for,
  // so the cluster's DNS, which knows who is up, answers; or without that DNS (one machine), the
  // next node's address. The session cookie isn't sent to other names, so those are given a
  // ticket instead. A page that may not move asks only its own name.
  var conf = document.querySelector("meta[name='haplak-rehome']");
  if (conf) {
    try { conf = JSON.parse(conf.getAttribute("content")); } catch (e) { conf = null; }
  }
  var csrf = meta ? meta.getAttribute("content") : null;
  var moving = new Mover(conf, location.host);
  var animator = new Animator();
  var liveSocket = new LiveView.LiveSocket("/live", Phoenix.Socket, {
    // Asked for each time the page connects. The app's own (window.HaplakParams, an object or a
    // function that makes one) can't take the place of these.
    params: function () {
      var own = window.HaplakParams;
      return Object.assign({}, typeof own === "function" ? own() : own, { _csrf_token: csrf, _tz: tz });
    },
    hooks: hooks,
    uploaders: uploaders,
    transport: transportFor(moving),
    dom: animator.dom,
  });
  // Probes. A node that has vanished (its host lost power, or its network) closes nothing, and
  // the heartbeat notices only after 30 to 60 s. So the page pings its node at once when it
  // matters: when an event has had no answer for 2 s, when the tab is shown again, and when the
  // browser says it's back online. If nothing at all is heard from the node within 2 s (any
  // message counts, an upload's replies among them), the page does as Phoenix does when a
  // heartbeat goes unanswered: it closes the socket and connects again, perhaps to another node.
  var PROBE_MS = 2000;
  var socket = liveSocket.getSocket();
  // How many messages have been heard: a count, not a time, as two can share a millisecond.
  var heard = 0, probing = false, oldest = null, waiting = null;
  socket.onMessage(function (msg) {
    heard += 1; oldest = null;
    if (msg && /^lv:/.test(msg.topic)) { animator.hurry(); }
    // haplak's own messages: told to leave (perhaps where to), and a new ticket.
    if (msg && msg.topic === "haplak" && msg.payload) {
      if (msg.event === "leave") {
        moving.leave(msg.payload.reason, msg.payload.go);
        if (msg.payload.reason === "cannot-serve") { limited(true, msg.payload.wait); }
      }
      if (msg.event === "stay") { moving.stay(); limited(false); }
      if (msg.event === "ticket" && msg.payload.ticket) { moving.ticket = msg.payload.ticket; }
    }
  });
  function probe() {
    if (probing || !socket.isConnected()) { return; }
    probing = true;
    var before = heard;
    socket.ping(function () {});
    setTimeout(function () {
      probing = false;
      if (heard === before && socket.isConnected()) {
        socket.pendingHeartbeatRef = socket.pendingHeartbeatRef || socket.makeRef();
        socket.heartbeatTimeout();
      }
    }, PROBE_MS);
  }
  // The oldest event not yet answered: probed once it has waited 2 s.
  function sent() {
    if (!socket.isConnected()) { return; }
    if (oldest === null) { oldest = Date.now(); }
    if (waiting === null) { waiting = setTimeout(check, PROBE_MS); }
  }
  function check() {
    waiting = null;
    if (oldest === null) { return; }
    var waited = Date.now() - oldest;
    if (waited >= PROBE_MS) { oldest = null; probe(); } else { waiting = setTimeout(check, PROBE_MS - waited); }
  }
  [["click", "[phx-click]"], ["submit", "[phx-submit]"], ["input", "[phx-change]"]].forEach(function (on) {
    document.addEventListener(on[0], function (e) {
      if (e.target && e.target.closest && e.target.closest(on[1])) { sent(); }
    }, true);
  });
  document.addEventListener("visibilitychange", function () {
    if (document.visibilityState === "visible") { probe(); moving.wake(); }
  });
  window.addEventListener("online", function () { probe(); moving.wake(); });
  // Too old. When the node at the page's own name won't accept the page's token (the app's secret
  // has changed, or the page has been open for longer than a token lasts), only loading the page
  // again helps. It does so by itself, unless something typed would be lost, or it did so less
  // than a minute ago (nodes given different secrets would have it reload for ever): then it
  // offers to, and goes on asking.
  var RELOADED = "haplak:reloaded", typed = [];
  document.addEventListener("input", function (e) {
    if (e.target && typed.indexOf(e.target) < 0) { typed.push(e.target); }
  }, true);
  document.addEventListener("submit", function (e) {
    if (socket.isConnected()) { typed = typed.filter(function (el) { return el.form !== e.target; }); }
  }, true);
  function unsent() {
    return typed.some(function (el) {
      var text = el.type === "checkbox" || el.type === "radio" ? "chosen" : el.value === undefined ? el.textContent : el.value;
      return el.isConnected && String(text).trim() !== "";
    });
  }
  function reloading() {
    var now = Date.now(), reload = false;
    try {
      reload = !unsent() && Math.abs(now - Number(sessionStorage.getItem(RELOADED))) > 60000;
      if (reload) { sessionStorage.setItem(RELOADED, String(now)); }
    } catch (e) { reload = false; }
    if (reload) { location.reload(); } else { offerReload(); }
    return reload;
  }
  // Where the page connects, and asks. Its decisions take the time (and a random number) as
  // arguments, so tests/js/rehome.mjs can drive it without a browser.
  function Mover(conf, page) {
    this.may = !!conf;
    this.live = conf && conf.live || null;
    this.hosts = conf && conf.hosts || [];
    this.ticket = conf && conf.ticket || "";
    this.page = page;
    // The page's port, which other names are reached on too.
    var parts = /^(\[[^\]]*\]|[^:]*)(:\d+)?$/.exec(page);
    this.port = parts && parts[2] ? parts[2] : "";
    this.go = [];
    this.own = true;
    // The rounds of questions asked since a socket was last open, and when the first was.
    this.rounds = 0;
    this.since = null;
    this.last = 0;
    // Why the page is connecting again (none for its first socket), and how many attempts it
    // has made since: sent with each, for the node's figures (/metrics).
    this.why = null;
    this.tries = 0;
    // On one machine, the nodes after the page's own come first. That's the one at the page's
    // address or, for a page opened at localhost, at its port. (-1 if there's none.)
    var port = parts && parts[1] === "localhost" ? this.port : "";
    this.mine = this.hosts.findIndex(function (host) { return host === page || (port && host.slice(-port.length) === port); });
    this.turn = this.mine + 1;
    // Set while the page waits to ask again: asks now.
    this.waiting = null;
    // When a socket last opened, and how many in a row have ended soon after (and without being
    // told to leave): one that sent more than its node allows, say, and does so again each time.
    this.at = null;
    this.brief = 0;
    // The open socket (its transport), and whether its node has said that it can't serve.
    this.here = null;
    this.limited = false;
  }
  // Where the next socket goes without asking first: to a node the page was told to go to, or,
  // once after each loss, to its own name. Null when the page must ask.
  Mover.prototype.straight = function () {
    var host = null;
    if (this.go.length) {
      host = this.go.shift();
      host = /:\d+$/.test(host) ? host : host + this.port;
    } else if (this.own) {
      host = this.page;
    }
    this.own = false;
    if (host) { this.tried(); }
    return host;
  };
  // The next round: whom to ask, how long each has to answer (1 s, then 2, 4 and at most 8, so a
  // slow line still gets there), and how long to wait first. The first round follows a failure
  // at once; the rest are a second apart, or two once the page has been asking for a minute;
  // all wait up to 500 ms more, at random, so that a lost node's pages don't all ask at once.
  Mover.prototype.round = function (now, random) {
    var n = this.rounds++, other = this.other(now);
    if (this.since === null) { this.since = now; }
    this.tried();
    return {
      hosts: other ? [this.page, other] : [this.page],
      limit: Math.min(1000 * Math.pow(2, n), 8000),
      wait: (n === 0 ? 0 : now - this.since < 60000 ? 1000 : 2000) + Math.floor(random * 500),
    };
  };
  Mover.prototype.other = function (now) {
    if (this.live) {
      var tenths = Math.max(Math.floor(now / 100), this.last + 1);
      this.last = tenths;
      return "t" + tenths + "." + this.live + this.port;
    }
    for (var i = 0; i < this.hosts.length; i++) {
      var next = this.turn++ % this.hosts.length;
      if (next !== this.mine) { return this.hosts[next]; }
    }
    return null;
  };
  Mover.prototype.tried = function () { if (this.why) { this.tries += 1; } };
  // What a socket to `host` brings: a ticket, unless it's the page's own name.
  Mover.prototype.protocols = function (host) {
    return host === this.page || !this.ticket ? null : ["phoenix", "base64url.bearer.phx." + base64url(this.ticket)];
  };
  Mover.prototype.opened = function (now) { this.at = now; this.again(); this.own = true; this.go = []; this.why = null; this.tries = 0; };
  Mover.prototype.again = function () { this.rounds = 0; this.since = null; };
  // An open socket has ended: lost, unless its node said why first.
  Mover.prototype.closed = function (now) {
    this.brief = !this.why && this.at !== null && now - this.at < 10000 ? this.brief + 1 : 0;
    this.why = this.why || (this.may ? "lost" : null);
  };
  // How long to wait before connecting again: not at all, until two sockets in a row have ended
  // within ten seconds, then 1 s, 2, 4 and at most 30.
  Mover.prototype.pause = function () { return this.brief < 2 ? 0 : Math.min(1000 * Math.pow(2, this.brief - 2), 30000); };
  // The tab is shown again, or the browser is back online: a page waiting to ask does so now.
  Mover.prototype.wake = function () { if (this.waiting) { this.again(); this.waiting(); } };
  // The node it was told to leave serves again.
  Mover.prototype.stay = function () { this.opened(this.at); };
  // Told to leave: to the nodes named first; a node that can't serve isn't tried again by its
  // own name (the browser's old answer may name it), but asked.
  Mover.prototype.leave = function (reason, go) {
    this.go = (go || []).slice();
    this.own = !this.go.length && reason !== "cannot-serve";
    this.again();
    this.why = this.may ? reason || "lost" : null;
  };

  function base64url(text) {
    return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }

  // Asks whether `host` would take the page's socket: tells `then` its answer ("come", "limited",
  // "old" or "away"), or "none" if there's none within `limit` ms. An older node, which can't answer
  // (404), is up, so the page comes to it as pages did before.
  function ask(host, limit, then) {
    var own = host === moving.page, said = false, stop = new AbortController();
    var timer = setTimeout(function () { say("none"); stop.abort(); }, limit);
    function say(answer) {
      if (said) { return; }
      said = true;
      clearTimeout(timer);
      then(answer);
    }
    var to = new URL("/live/ready", location.href);
    to.host = host;
    // As text/plain, which a browser sends to another name without asking permission first.
    fetch(to.href, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: JSON.stringify(own ? { csrf: csrf } : { csrf: csrf, ticket: moving.ticket }),
      credentials: "omit",
      cache: "no-store",
      signal: stop.signal,
    }).then(function (reply) {
      if (reply.ok) { return reply.json().then(function (said) { say(said.ready); }); }
      say(own && (reply.status === 404 || reply.status === 405) ? "come" : "none");
    }).catch(function () { say("none"); });
  }

  // A WebSocket for the Phoenix client (its documented `transport` option), opening the real one
  // where the mover chooses, once a node has said to come: to the client, one attempt that takes
  // a while. Closed by the client, it says so at once: the client waits up to 1.5 s for a socket
  // to finish closing, which a vanished node's never does.
  function transportFor(mover) {
    function Transport(url) {
      var self = this, ws = null, at = null, timer = null, done = false;
      self.readyState = 0;
      self.protocol = "";
      self.binaryType = "arraybuffer";
      self.onopen = self.onerror = self.onmessage = self.onclose = null;
      Object.defineProperty(self, "bufferedAmount", { get: function () { return ws ? ws.bufferedAmount : 0; } });
      function finish(event) {
        if (done) { return; }
        done = true;
        clearTimeout(timer);
        if (self.readyState === 1) { gone(); }
        self.readyState = 3;
        if (self.onclose) { self.onclose(event); }
      }
      function gone() {
        mover.closed(Date.now());
        mover.again();
        mover.here = mover.waiting = null;
        limited(false);
      }
      function drop(code, reason) {
        if (!ws) { return; }
        ws.onopen = ws.onclose = ws.onerror = ws.onmessage = null;
        try { ws.close(code, reason); } catch (e) {}
      }
      function failed(why) {
        drop();
        if (self.onerror) { self.onerror(new Event("error")); }
        finish({ code: 1006, reason: why, wasClean: false });
      }
      // Asks the page's own name and another, round after round, until one says to come; or, if
      // none has a little after one said that it's limited, goes to that.
      function askAround() {
        var round = mover.round(Date.now(), Math.random());
        function now() {
          clearTimeout(timer);
          mover.waiting = null;
          var left = round.hosts.length, settled = false, second = null;
          function settle() { settled = true; clearTimeout(timer); open(second, 1000, 4000); }
          round.hosts.forEach(function (host) {
            ask(host, round.limit, function (answer) {
              if (self.readyState !== 0 || settled) { return; }
              left -= 1;
              var old = answer === "old" && host === mover.page;
              if (answer === "come") { second = host; settle(); return; }
              if (answer === "limited" && !second) { second = host; timer = setTimeout(settle, 500); }
              if (second) { if (!left) { settle(); } return; }
              settled = old || !left;
              if (settled && !(old && reloading())) { askAround(); }
            });
          });
        }
        mover.waiting = now;
        timer = setTimeout(now, round.wait);
      }
      // Opens the real socket. If it hasn't opened after `wait` ms, the page asks whether its
      // node is there: if so, it's the browser holding the socket back, so the page waits on;
      // with no such answer within `limit` ms, it gives up.
      function open(host, wait, limit) {
        var to = new URL(url, location.href);
        to.host = host;
        if (mover.why) {
          to.searchParams.set("haplak_moved", mover.why);
          to.searchParams.set("haplak_tries", String(mover.tries));
        }
        var protocols = mover.protocols(host);
        try {
          ws = protocols ? new WebSocket(to.href, protocols) : new WebSocket(to.href);
        } catch (e) {
          // Not from here: the client is told once it has this transport to hand.
          timer = setTimeout(function () { failed("refused here"); }, 0);
          return;
        }
        ws.binaryType = self.binaryType;
        function hold(wait, limit) {
          timer = setTimeout(function () {
            ask(host, limit, function (answer) {
              if (self.readyState !== 0) { return; }
              if (answer === "come" || answer === "limited") { hold(5000, 4000); } else { failed("not open in time"); }
            });
          }, wait);
        }
        hold(wait, limit);
        ws.onopen = function (e) {
          clearTimeout(timer);
          mover.opened(Date.now());
          mover.here = self;
          at = host;
          self.readyState = 1;
          self.protocol = ws.protocol;
          if (self.onopen) { self.onopen(e); }
        };
        ws.onmessage = function (e) { if (self.onmessage) { self.onmessage(e); } };
        ws.onerror = function (e) { if (self.onerror) { self.onerror(e); } };
        ws.onclose = finish;
      }
      // While its node is limited, asks the others as when lost, but over the open socket: moves
      // only to one that says to come, by closing this one, so that the client connects again.
      self.look = function (wait) {
        var round = mover.round(Date.now(), Math.random());
        var hosts = round.hosts.filter(function (host) { return host !== at; });
        function now() {
          clearTimeout(timer);
          mover.waiting = null;
          if (self.readyState !== 1 || !mover.limited) { return; }
          var left = hosts.length, settled = !left;
          if (settled) { self.look(); }
          hosts.forEach(function (host) {
            ask(host, round.limit, function (answer) {
              if (self.readyState !== 1 || !mover.limited || settled) { return; }
              left -= 1;
              settled = answer === "come" || !left;
              if (answer === "come") {
                mover.leave("cannot-serve", [host]);
                mover.tries = 0;
                drop();
                finish({ code: 1006, reason: "moving", wasClean: false });
              } else if (settled) { self.look(); }
            });
          });
        }
        mover.waiting = now;
        timer = setTimeout(now, round.wait + (wait || 0));
      };
      self.send = function (data) { ws.send(data); };
      self.close = function (code, reason) {
        clearTimeout(timer);
        mover.waiting = null;
        drop(code, reason);
        setTimeout(function () { finish({ code: code || 1000, reason: reason || "", wasClean: true }); }, 0);
        // Closed by the client: a heartbeat or probe went unanswered.
        if (self.readyState === 1) { gone(); }
        self.readyState = 3;
      };
      var straight = mover.straight(), pause = mover.pause();
      if (!straight) { askAround(); } else if (pause) {
        timer = setTimeout(function () { open(straight, 500, 500); }, pause);
      } else { open(straight, 500, 500); }
    }
    return Transport;
  }

  // What `:animate` (movement) and `:highlight` (colour) in a template do. The client calls the four
  // functions in `dom` as it changes the page. They find what came, what went and what changed, and
  // mark what's to move `data-haplak-now`, and what's to be coloured `data-haplak-lit`, for view.css
  // to do, for as long as the browser says that takes.
  // tools/browser-lab/animate.mjs tests it, in real browsers.
  function Animator() {
    var NOW = "data-haplak-now", LIT = "data-haplak-lit", FOLD = "data-haplak-fold";
    // What the script sets on an element as it's animated, for view.css and the app's keyframes.
    var GIVEN = ["--haplak-height", "--haplak-gap", "--haplak-animate-in", "--haplak-animate-out"];
    // Moving these in the page would reload them, or lose what's being typed.
    var DELICATE = "input, select, textarea, iframe, video, audio, object, embed, [contenteditable]";
    var LONGEST_MS = 10000;
    // The app's switches for its every page (`Live::animate` and `Live::highlight`).
    var never = said("animate") === "never", colour = said("highlight");
    // The pages that have been drawn once, by their elements: nothing in them flashes until then.
    var drawn = new WeakSet();
    // The change being made: its page, whether to show it, and what it adds, takes and changes.
    var changing = false, page = null, may = false, added = [], leaving = [], changed = [];
    // The visitor followed a link to other rows of the same page, which aren't news.
    var asked = false;
    // What's marked now, but not what's going: what each element did, when it began, and its timers.
    var lit = new Map();
    // What's going: the client keeps back every change to the page until all of these are done.
    var going = [];
    var warned = {};

    // A fault in here must never keep the page from changing.
    function safe(f) {
      return function (a, b) {
        try { f(a, b); } catch (e) { console.error("haplak: :animate failed", e); }
      };
    }
    function said(what) {
      var meta = document.querySelector("meta[name='haplak-" + what + "']");
      return meta ? meta.content : "";
    }
    // Whether anything moves: not if the app or the visitor would rather that it didn't.
    function moving() { return !never && !window.matchMedia("(prefers-reduced-motion: reduce)").matches; }
    function moves(el) { return el.hasAttribute("data-haplak-animate") && moving(); }
    // When the element is coloured: as it comes and goes ("row"), as its text changes ("value"), or "both".
    function lights(el) {
      if (el.nodeType !== 1 || colour === "never") { return null; }
      return el.getAttribute("data-haplak-highlight") || (colour === "always" ? el.getAttribute("data-haplak-animate") : null);
    }

    var begin = safe(function (container) {
      lit.forEach(function (l, el) { unfold(el); });
      page = container.closest("[data-phx-main]");
      changing = true; added = []; leaving = []; changed = [];
      may = !!page && drawn.has(page) && !asked && document.visibilityState === "visible" && !!page.getAnimations;
      // The client makes the change at once, so if it hasn't said that it has ended, it failed.
      Promise.resolve().then(function () { if (changing) { end(); } });
    });
    var updating = safe(function (from, to) {
      // The new HTML knows nothing of the marks, so would take them away.
      if (lit.has(from)) {
        [NOW, LIT, FOLD].forEach(function (a) { if (from.hasAttribute(a)) { to.setAttribute(a, from.getAttribute(a)); } });
        GIVEN.forEach(function (p) {
          var v = from.style.getPropertyValue(p);
          if (v) { to.style.setProperty(p, v); }
        });
      }
      var k = may && lights(from);
      if ((k === "value" || k === "both") && from.textContent !== to.textContent) { changed.push(from); }
    });
    var adding = safe(function (el) {
      if (!may || el.nodeType !== 1) { return; }
      var k = lights(el);
      if (k === "row" || k === "both" || moves(el)) { added.push(el); }
    });
    var end = safe(function () {
      changing = false;
      if (page) { drawn.add(page); }
      var come = added, go = leaving, other = changed;
      added = []; leaving = []; changed = [];
      try {
        settle();
        start(come, go);
        // (A row that is still opening goes on doing so.)
        mark(other.filter(function (el) { return el.isConnected && !(lit.has(el) && lit.get(el).what === "added"); })
          .map(function (el) { return { el: el, what: "changed", lit: true }; }));
      } catch (e) {
        go.forEach(function (g) { g.done(); });
        throw e;
      }
    });
    this.dom = { onPatchStart: begin, onBeforeElUpdated: updating, onNodeAdded: adding, onPatchEnd: end };

    // `phx-remove` sends this for a row that has gone, which stays until `done` is called. Outside
    // a change to the page, it's the page that is being left, and its rows needn't be seen off.
    document.addEventListener("haplak:remove", function (e) {
      var done = e.detail && e.detail.done;
      if (typeof done !== "function") { return; }
      if (changing && may && moving()) { leaving.push({ el: e.target, what: "removed", done: done }); } else { done(); }
    });
    window.addEventListener("phx:page-loading-start", function (e) { asked = !!e.detail && e.detail.kind === "patch"; });
    window.addEventListener("phx:page-loading-stop", function () { asked = false; });

    // Something more has come for the page, or the visitor has clicked: neither waits for a row to
    // go. (The client tells of a message once it has acted on it, so what went with that same
    // message is let be.)
    function hurry() {
      var cut = going.filter(function (g) { return !g.fresh; }).map(function (g) { return g.el.parentElement; });
      // Rows that were opening as those closed are opened now, so that the list keeps its height.
      lit.forEach(function (l, el) {
        if (l.what === "added" && cut.indexOf(el.parentElement) >= 0) { l.opened = true; opening(el).forEach(function (a) { a.finish(); }); }
      });
      going = going.filter(function (g) {
        if (g.fresh) { return true; }
        clearTimeout(g.timer); g.done();
        return false;
      });
    }
    this.hurry = hurry;
    // The animations that open a row (and its cells): all but its colour, and any that never end.
    function opening(row) {
      return row.getAnimations({ subtree: true }).filter(function (a) {
        var el = a.effect && a.effect.target;
        return a.animationName !== "haplak-lit" && (el === row || row.hasAttribute(FOLD)) && a.effect.getComputedTiming().endTime < Infinity;
      });
    }
    document.addEventListener("click", hurry, true);

    // The rows that came, and those that went, unless a list has too many of them.
    function start(come, go) {
      come = come.filter(function (el) { return el.isConnected && !come.some(function (o) { return o !== el && o.contains(el); }); });
      var all = come.map(function (el) { return { el: el, what: "added" }; }).concat(go), lists = new Map();
      all.forEach(function (c) {
        c.move = moves(c.el);
        c.lit = !!lights(c.el);
        var list = c.el.parentElement;
        lists.set(list, (lists.get(list) || 0) + 1);
      });
      lists.forEach(function (count, list) {
        var most = parseInt(getComputedStyle(list).getPropertyValue("--haplak-animate-most"), 10);
        lists.set(list, count <= (isNaN(most) ? 20 : most));
      });
      mark(all.filter(function (c) {
        var ok = lists.get(c.el.parentElement) && alone(c.el);
        if (!ok && c.done) { c.done(); }
        return ok;
      }));
    }
    // Whether the element is the only one with its id: if not, the client can't tell which is which.
    function alone(el) {
      if (!el.id || document.querySelectorAll("[id=\"" + CSS.escape(el.id) + "\"]").length < 2) { return true; }
      if (!warned[el.id]) {
        warned[el.id] = true;
        console.warn("haplak: two elements have the id \"" + el.id + "\", so :animate and :highlight can't tell them apart. Give each an id of its own.");
      }
      return false;
    }

    // Marks each element (`move`, `lit` or both), and sees to the end of it. Everything is measured before anything is
    // changed, so that the browser lays the page out once, not once for each row.
    function mark(all) {
      all.forEach(function (c) {
        clear(c.el);
        if (!c.move) { return; }
        var style = getComputedStyle(c.el), list = getComputedStyle(c.el.parentElement);
        var name = c.what === "added" ? "--haplak-animate-in" : "--haplak-animate-out", effect = style.getPropertyValue(name).trim();
        var folds = !effect || effect === "haplak-open" || effect === "haplak-close";
        c.given = {};
        if (style.display === "table-row") {
          if (folds) { c.given[name] = "none"; c.cells = !c.el.querySelector(DELICATE); c.fold = true; }
        } else if (/px$/.test(style.height) && !/^table/.test(style.display)) {
          c.given["--haplak-height"] = style.height;
          var column = /grid/.test(list.display) || (/flex/.test(list.display) && /^column/.test(list.flexDirection));
          // What it takes up beside its height: a margin of less than nothing makes up for it. (Browsers
          // round borders to whole pixels, so one that shrank would make the list jump.)
          var more = (column && parseFloat(list.rowGap) || 0) + parseFloat(style.borderTopWidth) + parseFloat(style.borderBottomWidth);
          if (more > 0) { c.given["--haplak-gap"] = "-" + more + "px"; }
        } else if (folds) {
          c.given[name] = c.what === "added" ? "haplak-fade" : "haplak-fade-out";
        }
      });
      // A table's row is never shorter than what its cells hold, so that goes in boxes that are.
      all.forEach(function (c) { if (c.cells) { c.boxes = fold(c.el); } });
      all.forEach(function (c) { if (c.boxes) { c.heights = c.boxes.map(function (b) { return getComputedStyle(b).height; }); } });
      all.forEach(function (c) {
        for (var p in c.given) { c.el.style.setProperty(p, c.given[p]); }
        (c.boxes || []).forEach(function (b, i) { b.style.setProperty("--haplak-height", c.heights[i]); });
        if (c.fold) { c.el.setAttribute(FOLD, ""); }
        if (c.what === "removed") { c.el.inert = true; }
        if (c.move) { c.el.setAttribute(NOW, c.what); }
        if (c.lit) { c.el.setAttribute(LIT, c.what); }
      });
      all.forEach(function (c) {
        var parts = c.fold ? Array.from(c.el.children).concat(c.boxes || []) : [];
        var folding = Math.max.apply(null, [0].concat(parts.map(lasts))), all = Math.max(folding, lasts(c.el));
        if (c.what === "removed") {
          c.fresh = true;
          Promise.resolve().then(function () { c.fresh = false; });
          c.timer = setTimeout(function () { going = going.filter(function (g) { return g !== c; }); c.done(); }, all);
          going.push(c);
          return;
        }
        var l = { what: c.what, at: performance.now(), timers: [] };
        if (c.fold) { l.timers.push(setTimeout(function () { unfold(c.el); }, folding)); }
        l.timers.push(setTimeout(function () { clear(c.el); }, all));
        lit.set(c.el, l);
      });
    }
    // How long the element's own animations last, but for any that never end.
    function lasts(el) {
      return el.getAnimations().reduce(function (ms, a) {
        var t = a.effect ? Number(a.effect.getComputedTiming().endTime) : 0;
        return t < Infinity ? Math.max(ms, Math.min(t, LONGEST_MS)) : ms;
      }, 0);
    }
    function fold(row) {
      return Array.from(row.children).map(function (cell) {
        var box = document.createElement("div");
        box.className = "haplak-fold";
        while (cell.firstChild) { box.appendChild(cell.firstChild); }
        cell.appendChild(box);
        return box;
      });
    }
    // Puts a row's cells back as the client knows them.
    function unfold(row) {
      if (!row.hasAttribute(FOLD)) { return; }
      row.removeAttribute(FOLD);
      var focused = document.activeElement;
      Array.from(row.children).forEach(function (cell) {
        var box = cell.firstChild;
        if (box && box.className === "haplak-fold") { box.replaceWith.apply(box, Array.from(box.childNodes)); }
      });
      if (focused && row.contains(focused) && focused !== document.activeElement) { focused.focus({ preventScroll: true }); }
    }
    // Takes an element's marks away.
    function clear(el) {
      var l = lit.get(el);
      if (!l) { return; }
      l.timers.forEach(clearTimeout);
      lit.delete(el);
      unfold(el);
      el.removeAttribute(NOW);
      el.removeAttribute(LIT);
      GIVEN.forEach(function (p) { el.style.removeProperty(p); });
      if (!el.getAttribute("style")) { el.removeAttribute("style"); }
      void el.offsetWidth; // so that the same mark, put back at once, starts again
    }
    // After a change: the browser starts an element's animations again if it was moved (as rows are
    // by one that comes before them), so they're put back to where they were.
    function settle() {
      var now = performance.now();
      lit.forEach(function (l, el) {
        if (!el.isConnected) { l.timers.forEach(clearTimeout); lit.delete(el); return; }
        el.getAnimations().forEach(function (a) {
          var t = a.effect ? Number(a.effect.getComputedTiming().endTime) : Infinity;
          if (t < Infinity && Number(a.currentTime) < now - l.at - 20) { a.currentTime = now - l.at; }
        });
        if (l.opened) { opening(el).forEach(function (a) { a.finish(); }); }
      });
    }
  }

  window.HaplakMover = Mover;
  window.liveSocket = liveSocket;
  // Last, once everything above is defined, as connecting makes the first transport at once, and
  // once the app's own scripts have run: they're deferred, as this is, so all have by then.
  var connected = false;
  function connect() {
    if (!connected) { connected = true; liveSocket.connect(); }
  }
  if (document.readyState === "complete") { connect(); } else {
    document.addEventListener("DOMContentLoaded", connect);
    window.addEventListener("load", connect);
  }
})();
