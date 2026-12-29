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
  function offerReload() {
    var notice = document.querySelector(".haplak-updated");
    if (notice) { notice.hidden = false; }
  }
  window.addEventListener("phx:haplak:stale", offerReload);
  document.addEventListener("click", function (e) {
    if (e.target.closest && e.target.closest(".haplak-updated button")) { window.location.reload(); }
  });
  // The page's node can't serve (it has no majority, say). There may be no node that can, so the
  // page stays, says that changes can't be saved, and asks the others until one can take it.
  function limited(on) {
    var notice = document.querySelector(".haplak-limited"), before = moving.limited;
    if (notice) { notice.hidden = !on; }
    moving.limited = on;
    if (on && !before && moving.here) { moving.here.look(); }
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
  var liveSocket = new LiveView.LiveSocket("/live", Phoenix.Socket, {
    params: { _csrf_token: csrf, _tz: tz },
    hooks: hooks,
    transport: transportFor(moving),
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
    if (msg && msg.topic === "haplak" && msg.payload) {
      if (msg.event === "leave") {
        moving.leave(msg.payload.reason, msg.payload.go);
        if (msg.payload.reason === "cannot-serve") { limited(true); }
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
    // On one machine, the nodes after the page's own come first.
    this.turn = this.hosts.indexOf(page) + 1;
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
      var host = this.hosts[this.turn++ % this.hosts.length];
      if (host !== this.page) { return host; }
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
      self.look = function () {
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
        timer = setTimeout(now, round.wait);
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

  window.HaplakMover = Mover;
  // Last, once everything above is defined: connecting makes the first transport at once.
  liveSocket.connect();
  window.liveSocket = liveSocket;
})();
