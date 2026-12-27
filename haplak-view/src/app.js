(function () {
  var meta = document.querySelector("meta[name='csrf-token']");
  var tz = "";
  try { tz = Intl.DateTimeFormat().resolvedOptions().timeZone || ""; } catch (e) {}
  if (tz) { document.cookie = "haplak_tz=" + encodeURIComponent(tz) + "; Path=/; Max-Age=31536000; SameSite=Lax"; }
  // The app's hooks: its own scripts add to this, before or after this one runs.
  var hooks = window.HaplakHooks = window.HaplakHooks || {};
  // Each join names the page's scripts and stylesheets; if the node's differ (it was rebuilt or
  // upgraded since the page was drawn), it says so, and the page offers a reload rather than
  // reloading, which would lose anything typed but not sent.
  document.querySelectorAll("script[src], link[rel~='stylesheet'][href]").forEach(function (el) { el.setAttribute("phx-track-static", ""); });
  window.addEventListener("phx:haplak:stale", function () {
    var notice = document.querySelector(".haplak-updated");
    if (notice) { notice.hidden = false; }
  });
  document.addEventListener("click", function (e) {
    if (e.target.closest && e.target.closest(".haplak-updated button")) { window.location.reload(); }
  });
  // Moving. When the node has gone, the next socket tries the page's own name, as before
  // (enough after a crash: the browser goes on to its next address when refused), then, if that
  // fails or hasn't opened within a second, a name never asked for, t<tenths of a
  // second>.live.<zone>, which no browser or resolver can hold an old answer for, so the cluster's
  // DNS, which knows who is up, answers. A page told to leave tries the nodes it was told to go
  // to first. Without the cluster's DNS (one machine), it tries each node's address in turn.
  // The session cookie isn't sent to other names, so those sockets carry a ticket instead.
  var moving = null;
  var conf = document.querySelector("meta[name='haplak-rehome']");
  if (conf) {
    try { conf = JSON.parse(conf.getAttribute("content")); } catch (e) { conf = null; }
  }
  if (conf) { moving = new Mover(conf, location.host); }
  var liveSocket = new LiveView.LiveSocket("/live", Phoenix.Socket, {
    params: { _csrf_token: meta ? meta.getAttribute("content") : null, _tz: tz },
    hooks: hooks,
    transport: moving ? transportFor(moving) : undefined,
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
    // haplak's own messages: told to leave (perhaps where to), and a new ticket.
    if (moving && msg && msg.topic === "haplak" && msg.payload) {
      if (msg.event === "leave") { moving.leave(msg.payload.reason, msg.payload.go); }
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
    if (document.visibilityState === "visible") { probe(); }
  });
  window.addEventListener("online", probe);
  // Where each attempt goes, and how long it may take to open. Its decisions take the time (and
  // a random number) as arguments, so tests/js/probes.mjs can drive it without a browser.
  function Mover(conf, page) {
    this.live = conf.live || null;
    this.hosts = conf.hosts || [];
    this.ticket = conf.ticket || "";
    this.page = page;
    // The page's port, which other names are reached on too.
    var parts = /^(\[[^\]]*\]|[^:]*)(:\d+)?$/.exec(page);
    this.port = parts && parts[2] ? parts[2] : "";
    this.go = [];
    this.own = true;
    this.failures = 0;
    this.last = 0;
    // Why the page is connecting again (none for its first socket), and how many attempts it
    // has made since: sent with each, for the node's figures (/metrics).
    this.why = null;
    this.tries = 0;
    // On one machine, the nodes after the page's own come first: its own was tried already.
    this.turn = this.hosts.indexOf(page) + 1;
  }
  // The first attempt after a loss uses the page's own name, unless told otherwise; each later
  // one a new name. Each may take 1 s to open, then 2, 4 and at most 8 (a slow line still gets
  // there); every attempt but the first after a loss waits up to 500 ms more, at random, so that
  // a lost node's pages don't all arrive at once.
  Mover.prototype.next = function (now, random) {
    var host, first = this.failures === 0;
    if (this.go.length) {
      host = this.go.shift();
      host = /:\d+$/.test(host) ? host : host + this.port;
    } else if (this.own) {
      host = this.page;
    } else if (this.live) {
      var tenths = Math.max(Math.floor(now / 100), this.last + 1);
      this.last = tenths;
      host = "t" + tenths + "." + this.live + this.port;
    } else if (this.hosts.length) {
      host = this.hosts[this.turn++ % this.hosts.length];
    } else {
      host = this.page;
    }
    this.own = false;
    if (this.why) { this.tries += 1; }
    return {
      host: host,
      why: this.why,
      tries: this.tries,
      protocols: host === this.page || !this.ticket ? null : ["phoenix", "base64url.bearer.phx." + base64url(this.ticket)],
      timeout: Math.min(1000 * Math.pow(2, this.failures), 8000),
      delay: first ? 0 : Math.floor(random * 500),
    };
  };
  Mover.prototype.opened = function () { this.failures = 0; this.own = true; this.go = []; this.why = null; this.tries = 0; };
  // An open socket has ended: lost, unless its node said why first.
  Mover.prototype.closed = function () { this.why = this.why || "lost"; };
  Mover.prototype.failed = function () { this.failures += 1; };
  // Told to leave: to the nodes named first; a node that can't serve isn't asked again by its
  // own name (the browser's old answer may name it), but by a new one.
  Mover.prototype.leave = function (reason, go) {
    this.go = (go || []).slice();
    this.own = !this.go.length && reason !== "cannot-serve";
    this.failures = 0;
    this.why = reason || "lost";
  };

  function base64url(text) {
    return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }

  // A WebSocket for the Phoenix client (its documented `transport` option), opening the real one
  // at the name the mover chooses. Closed by the client, it says so at once: the client waits up
  // to 1.5 s for a socket to finish closing, which a vanished node's never does.
  function transportFor(mover) {
    function Transport(url) {
      var self = this, ws = null, timer = null, done = false;
      self.readyState = 0;
      self.protocol = "";
      self.binaryType = "arraybuffer";
      self.onopen = self.onerror = self.onmessage = self.onclose = null;
      Object.defineProperty(self, "bufferedAmount", { get: function () { return ws ? ws.bufferedAmount : 0; } });
      var choice = mover.next(Date.now(), Math.random());
      function finish(event) {
        if (done) { return; }
        done = true;
        clearTimeout(timer);
        if (self.readyState === 1) { mover.closed(); }
        self.readyState = 3;
        if (self.onclose) { self.onclose(event); }
      }
      function failed(why) {
        mover.failed();
        if (ws) { ws.onopen = ws.onclose = ws.onerror = ws.onmessage = null; try { ws.close(); } catch (e) {} }
        if (self.onerror) { self.onerror(new Event("error")); }
        finish({ code: 1006, reason: why, wasClean: false });
      }
      function start() {
        if (done) { return; }
        var to = new URL(url, location.href);
        to.host = choice.host;
        if (choice.why) {
          to.searchParams.set("haplak_moved", choice.why);
          to.searchParams.set("haplak_tries", String(choice.tries));
        }
        try {
          ws = choice.protocols ? new WebSocket(to.href, choice.protocols) : new WebSocket(to.href);
        } catch (e) {
          failed("refused here");
          return;
        }
        ws.binaryType = self.binaryType;
        timer = setTimeout(function () { failed("not open in time"); }, choice.timeout);
        ws.onopen = function (e) {
          clearTimeout(timer);
          mover.opened();
          self.readyState = 1;
          self.protocol = ws.protocol;
          if (self.onopen) { self.onopen(e); }
        };
        ws.onmessage = function (e) { if (self.onmessage) { self.onmessage(e); } };
        ws.onerror = function (e) { if (self.onerror) { self.onerror(e); } };
        ws.onclose = function (e) {
          if (self.readyState !== 1) { mover.failed(); }
          finish(e);
        };
      }
      self.send = function (data) { ws.send(data); };
      self.close = function (code, reason) {
        if (ws) { ws.onopen = ws.onclose = ws.onerror = ws.onmessage = null; try { ws.close(code, reason); } catch (e) {} }
        setTimeout(function () { finish({ code: code || 1000, reason: reason || "", wasClean: true }); }, 0);
        // Closed by the client: a heartbeat or probe went unanswered.
        if (self.readyState === 1) { mover.closed(); }
        self.readyState = 3;
      };
      if (choice.delay) { setTimeout(start, choice.delay); } else { start(); }
    }
    return Transport;
  }

  window.HaplakMover = Mover;
  // Last, once everything above is defined: connecting makes the first transport at once.
  liveSocket.connect();
  window.liveSocket = liveSocket;
})();
