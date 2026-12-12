(function () {
  var root = document.documentElement;
  var VERSION = root.dataset.version || "0.3.2";
  var reducedMotion =
    window.matchMedia &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  root.classList.add("js");

  // ---------- smooth anchor scroll ----------
  function scrollToTarget(target) {
    if (reducedMotion) {
      target.scrollIntoView({ behavior: "auto" });
      return;
    }
    var header = document.querySelector(".top");
    var offset = (header ? header.offsetHeight : 64) + 20;
    var startY = window.scrollY;
    var targetY = Math.max(
      0,
      target === document.body
        ? 0
        : target.getBoundingClientRect().top + startY - offset,
    );
    var dist = targetY - startY;
    if (Math.abs(dist) < 2) return;

    var dur = Math.min(720, Math.max(360, Math.abs(dist) * 0.45));
    var t0 = null;
    function easeOutCubic(x) {
      return 1 - Math.pow(1 - x, 3);
    }
    function step(ts) {
      if (!t0) t0 = ts;
      var p = Math.min(1, (ts - t0) / dur);
      window.scrollTo(0, startY + dist * easeOutCubic(p));
      if (p < 1) requestAnimationFrame(step);
    }
    requestAnimationFrame(step);
  }

  document.addEventListener("click", function (e) {
    var a = e.target.closest && e.target.closest('a[href^="#"]');
    if (
      !a ||
      e.defaultPrevented ||
      e.button !== 0 ||
      e.metaKey ||
      e.ctrlKey ||
      e.shiftKey ||
      e.altKey
    ) {
      return;
    }
    var id = decodeURIComponent(a.getAttribute("href").slice(1));
    var target = id ? document.getElementById(id) : document.body;
    if (!target) return;
    e.preventDefault();
    scrollToTarget(target);
    if (id) {
      history.replaceState(
        null,
        "",
        location.pathname + location.search + "#" + id,
      );
      if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
      target.focus({ preventScroll: true });
    }
  });

  // ---------- version & asset links ----------
  document.querySelectorAll("[data-ver]").forEach(function (el) {
    el.textContent = VERSION;
  });
  document.querySelectorAll("a[data-asset]").forEach(function (a) {
    var t = a.dataset.asset;
    var file =
      t === "SHA256SUMS" ? t : "recalla-v" + VERSION + "-" + t + ".tar.gz";
    a.href =
      "https://github.com/damndeepesh/recalla/releases/download/v" +
      VERSION +
      "/" +
      file;
  });

  // ---------- accessible tabs ----------
  document.querySelectorAll('[role="tablist"]').forEach(function (list) {
    var tabs = Array.prototype.slice.call(
      list.querySelectorAll('[role="tab"]'),
    );
    function select(tab, focus) {
      tabs.forEach(function (t) {
        var on = t === tab;
        var panel = document.getElementById(t.getAttribute("aria-controls"));
        t.setAttribute("aria-selected", on);
        t.tabIndex = on ? 0 : -1;
        if (panel) {
          panel.hidden = !on;
          panel.classList.toggle("is-active", on);
        }
      });
      if (focus) tab.focus();
    }
    tabs.forEach(function (t, i) {
      t.addEventListener("click", function () {
        select(t);
      });
      t.addEventListener("keydown", function (e) {
        var k = {
          ArrowRight: i + 1,
          ArrowLeft: i - 1,
          Home: 0,
          End: tabs.length - 1,
        }[e.key];
        if (k === undefined) return;
        e.preventDefault();
        select(tabs[(k + tabs.length) % tabs.length], true);
      });
    });
    if (tabs.length) select(tabs[0]);
  });

  // ---------- toast + copy buttons ----------
  var live = document.getElementById("live");
  var toast = document.getElementById("toast");
  var toastMsg = document.getElementById("toast-msg");
  var toastTimer = null;

  function copyText(text) {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      return navigator.clipboard.writeText(text);
    }
    return new Promise(function (res, rej) {
      try {
        var ta = document.createElement("textarea");
        ta.value = text;
        ta.setAttribute("readonly", "");
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        var ok = document.execCommand("copy");
        document.body.removeChild(ta);
        ok ? res() : rej();
      } catch (err) {
        rej(err);
      }
    });
  }

  function showToast(msg) {
    if (!toast || !toastMsg) return;
    toastMsg.textContent = msg;
    toast.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(function () {
      toast.hidden = true;
    }, 2200);
  }

  function flashCopied(btn, idleLabel, text) {
    var okText = idleLabel === "Copy" ? "✓ Copied" : "✓ Copied";
    var lbl = btn.querySelector(".copy-lbl") || btn;
    lbl.textContent = okText;
    btn.classList.add("is-done");
    showToast("Copied: " + text);
    if (live) {
      live.textContent = "";
      setTimeout(function () {
        live.textContent = "Copied " + text;
      }, 30);
    }
    clearTimeout(btn._t);
    btn._t = setTimeout(function () {
      lbl.textContent = idleLabel;
      btn.classList.remove("is-done");
    }, 1800);
  }

  document.querySelectorAll(".cmd .copy").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var text = btn.parentNode
        .querySelector("[data-copy]")
        .textContent.replace(/\s+/g, " ")
        .trim();
      copyText(text).then(
        function () {
          flashCopied(btn, "Copy", text);
        },
        function () {
          showToast("Copy failed — select text manually");
        },
      );
    });
  });

  document.querySelectorAll(".mini-copy").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var text = btn.dataset.copyText || "";
      if (!text) return;
      copyText(text).then(
        function () {
          flashCopied(btn, "Copy command", text);
        },
        function () {
          showToast("Copy failed — select text manually");
        },
      );
    });
  });

  // ---------- install modal pop-up ----------
  var installModal = document.getElementById("install-modal");
  var modalClose = document.getElementById("modal-close");
  var lastOpener = null;

  if (installModal && typeof installModal.showModal === "function") {
    document.querySelectorAll("[data-open-install]").forEach(function (trigger) {
      trigger.addEventListener("click", function (e) {
        e.preventDefault();
        lastOpener = trigger;
        if (!installModal.open) {
          installModal.showModal();
        }
      });
    });

    if (modalClose) {
      modalClose.addEventListener("click", function () {
        installModal.close();
      });
    }

    installModal.addEventListener("click", function (e) {
      if (e.target === installModal) {
        installModal.close();
      }
    });

    installModal.addEventListener("close", function () {
      if (lastOpener && typeof lastOpener.focus === "function") {
        lastOpener.focus();
      }
    });
  }

  // ---------- platform binary detection ----------
  function detect(arch) {
    var ua = navigator.userAgent || "";
    var uad = navigator.userAgentData;
    var plat = (
      (uad && uad.platform) ||
      navigator.platform ||
      ""
    ).toLowerCase();
    var win = /^win/.test(plat) || /Windows/.test(ua);
    if (win) return;
    var os =
      /mac/.test(plat) || /Macintosh/.test(ua)
        ? "mac"
        : /linux/.test(plat) || (/Linux/.test(ua) && !/Android/.test(ua))
          ? "linux"
          : null;
    if (!os) return;
    var a =
      arch ||
      (/aarch64|arm64|armv8/i.test(ua + plat)
        ? "arm"
        : os === "linux"
          ? "x64"
          : null);
    document
      .querySelectorAll('.bin[data-os="' + os + '"]')
      .forEach(function (c) {
        if (!a || c.dataset.arch === a) c.classList.add("is-rec");
      });
  }
  var uad = navigator.userAgentData;
  if (uad && uad.getHighEntropyValues) {
    uad.getHighEntropyValues(["architecture"]).then(
      function (v) {
        detect(
          v.architecture === "arm"
            ? "arm"
            : v.architecture === "x86"
              ? "x64"
              : null,
        );
      },
      function () {
        detect();
      },
    );
  } else {
    detect();
  }

  // ---------- on-scroll reveals & number count-up ----------
  document.querySelectorAll("[data-stagger]").forEach(function (group) {
    group.querySelectorAll("[data-reveal-item]").forEach(function (item, idx) {
      item.style.setProperty("--stagger-d", Math.min(idx * 65, 325) + "ms");
    });
  });

  function animateNumber(el) {
    if (el.dataset.counted) return;
    el.dataset.counted = "1";
    var target = parseFloat(el.dataset.count);
    var decimals = parseInt(el.dataset.decimals || "0", 10);
    var prefix = el.dataset.prefix || "";
    var suffix = el.dataset.suffix || "";
    if (isNaN(target) || reducedMotion) return;

    var dur = 800;
    var t0 = null;
    function frame(ts) {
      if (!t0) t0 = ts;
      var p = Math.min(1, (ts - t0) / dur);
      var eased = 1 - Math.pow(1 - p, 4);
      var val = (target * eased).toFixed(decimals);
      el.innerHTML =
        prefix + val + (suffix ? "<span>" + suffix + "</span>" : "");
      if (p < 1) requestAnimationFrame(frame);
    }
    requestAnimationFrame(frame);
  }

  var revealTargets = document.querySelectorAll(
    "[data-reveal], [data-reveal-item]",
  );
  if (reducedMotion || !("IntersectionObserver" in window)) {
    revealTargets.forEach(function (el) {
      el.classList.add("is-visible");
    });
  } else {
    var io = new IntersectionObserver(
      function (entries) {
        entries.forEach(function (entry) {
          if (!entry.isIntersecting) return;
          var el = entry.target;
          el.classList.add("is-visible");
          var fig = el.querySelector(".fig[data-count]");
          if (fig) animateNumber(fig);
          io.unobserve(el);
        });
      },
      { threshold: 0.12, rootMargin: "0px 0px -36px 0px" },
    );
    revealTargets.forEach(function (el) {
      io.observe(el);
    });
  }

  // ---------- scroll progress bar & active nav ----------
  var topBar = document.querySelector(".top");
  var scrollBar = document.getElementById("scroll-bar");
  var navLinks = Array.prototype.slice.call(
    document.querySelectorAll('.nav a[href^="#"]'),
  );
  var sections = navLinks
    .map(function (a) {
      var id = a.getAttribute("href").slice(1);
      return { link: a, sec: document.getElementById(id) };
    })
    .filter(function (x) {
      return !!x.sec;
    });

  var ticking = false;
  function onScroll() {
    ticking = false;
    var y = window.scrollY;
    if (topBar) topBar.classList.toggle("is-scrolled", y > 8);
    if (scrollBar) {
      var max = document.documentElement.scrollHeight - window.innerHeight;
      var pct = max > 0 ? Math.min(1, Math.max(0, y / max)) : 0;
      scrollBar.style.transform = "scaleX(" + pct.toFixed(4) + ")";
    }
    var cur = null;
    var probe = y + 140;
    sections.forEach(function (item) {
      if (item.sec.offsetTop <= probe) cur = item;
    });
    sections.forEach(function (item) {
      if (item === cur) item.link.setAttribute("aria-current", "true");
      else item.link.removeAttribute("aria-current");
    });
  }

  window.addEventListener(
    "scroll",
    function () {
      if (ticking) return;
      ticking = true;
      requestAnimationFrame(onScroll);
    },
    { passive: true },
  );
  onScroll();

  // ---------- ambient background canvas (drifting memory-anchor nodes & contours) ----------
  function initBackgroundCanvas() {
    var canvas = document.getElementById("bg-canvas");
    if (!canvas || !canvas.getContext) return;
    var ctx = canvas.getContext("2d");
    var w = 0;
    var h = 0;
    var dpr = 1;
    var nodes = [];
    var rafId = null;

    function seedNodes() {
      var count = Math.max(18, Math.min(42, Math.floor((w * h) / 38000)));
      nodes = [];
      for (var i = 0; i < count; i++) {
        nodes.push({
          x: Math.random() * w,
          y: Math.random() * h,
          vx: (Math.random() - 0.5) * 0.24,
          vy: (Math.random() - 0.5) * 0.2,
          r: 1.4 + Math.random() * 1.8,
          phase: Math.random() * Math.PI * 2,
          accent: i % 5 === 0,
        });
      }
    }

    function resize() {
      dpr = Math.min(2, window.devicePixelRatio || 1);
      w = window.innerWidth;
      h = window.innerHeight;
      canvas.width = Math.floor(w * dpr);
      canvas.height = Math.floor(h * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      seedNodes();
    }

    function drawFrame(now) {
      ctx.clearRect(0, 0, w, h);
      var t = now * 0.0004;
      var scrollShift = (window.scrollY || 0) * 0.08;

      // Subtle drifting horizon waves
      ctx.lineWidth = 1;
      for (var b = 0; b < 3; b++) {
        ctx.beginPath();
        ctx.strokeStyle =
          b === 1
            ? "rgba(138, 84, 20, 0.075)"
            : "rgba(27, 24, 18, 0.045)";
        var baseY = h * (0.26 + b * 0.26) - (scrollShift % (h * 0.35));
        for (var x = 0; x <= w; x += 28) {
          var y =
            baseY +
            Math.sin(x * 0.0032 + t * (1 + b * 0.25) + b * 2.1) * 26 +
            Math.cos(x * 0.0018 - t * 0.7) * 14;
          if (x === 0) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.stroke();
      }

      // Drifting memory-anchor nodes & proximity edges
      var linkDist = 175;
      for (var i = 0; i < nodes.length; i++) {
        var n = nodes[i];
        if (!reducedMotion) {
          n.x += n.vx;
          n.y += n.vy;
          if (n.x < -20) n.x = w + 20;
          if (n.x > w + 20) n.x = -20;
          if (n.y < -20) n.y = h + 20;
          if (n.y > h + 20) n.y = -20;
        }
        var ny = ((n.y - scrollShift * 0.45) % (h + 40) + (h + 40)) % (h + 40) - 20;

        for (var j = i + 1; j < nodes.length; j++) {
          var m = nodes[j];
          var my = ((m.y - scrollShift * 0.45) % (h + 40) + (h + 40)) % (h + 40) - 20;
          var dx = n.x - m.x;
          var dy = ny - my;
          var d = Math.hypot(dx, dy);
          if (d < linkDist) {
            var alpha = (1 - d / linkDist) * 0.095;
            ctx.beginPath();
            ctx.strokeStyle = "rgba(138, 84, 20, " + alpha.toFixed(3) + ")";
            ctx.moveTo(n.x, ny);
            ctx.lineTo(m.x, my);
            ctx.stroke();
          }
        }

        var pulse = 0.65 + 0.35 * Math.sin(t * 2.4 + n.phase);
        ctx.beginPath();
        ctx.arc(n.x, ny, n.r, 0, Math.PI * 2);
        ctx.fillStyle = n.accent
          ? "rgba(138, 84, 20, " + (0.24 * pulse).toFixed(3) + ")"
          : "rgba(27, 24, 18, " + (0.14 * pulse).toFixed(3) + ")";
        ctx.fill();
      }

      if (!reducedMotion && !document.hidden) {
        rafId = requestAnimationFrame(drawFrame);
      }
    }

    resize();
    if (reducedMotion) {
      drawFrame(0);
    } else {
      rafId = requestAnimationFrame(drawFrame);
      document.addEventListener("visibilitychange", function () {
        if (document.hidden && rafId) {
          cancelAnimationFrame(rafId);
          rafId = null;
        } else if (!document.hidden && !rafId) {
          rafId = requestAnimationFrame(drawFrame);
        }
      });
    }
    window.addEventListener("resize", resize);
  }

  initBackgroundCanvas();
})();
