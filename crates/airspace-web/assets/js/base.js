(() => {
  "use strict";

  const root = document.documentElement;
  const live = document.querySelector("[data-live]");
  const offline = document.querySelector("[data-offline]");
  const echoes = document.querySelector("[data-echo]");
  const toasts = document.querySelector("[data-toasts]");
  const unlock = document.querySelector("[data-unlock]");
  const tokenInput = unlock?.querySelector("input");
  const tokenKey = "airspace.token";
  const tokenPattern = /^[a-f0-9]{64}$/;
  const pending = new Map();
  const regionHtml = new Map();
  let token = "";
  let sample = Date.parse(offline?.dataset.sampledAt);
  let lost = offline ? !offline.hidden : false;
  let receivedReading = false;
  let feed;
  let hovered;
  let renewal;

  try {
    const saved = localStorage.getItem(tokenKey);
    if (tokenPattern.test(saved || "")) token = saved;
  } catch {
    // Storage can be unavailable in a private or restricted browsing context.
  }
  root.classList.toggle("view-only", !token);

  unlock?.addEventListener("submit", event => {
    event.preventDefault();
    const value = tokenInput.value;
    if (!tokenPattern.test(value)) return;
    try {
      localStorage.setItem(tokenKey, value);
    } catch {
      tokenInput.setCustomValidity("Token storage unavailable");
      tokenInput.reportValidity();
      return;
    }
    token = value;
    tokenInput.value = "";
    tokenInput.placeholder = "aspc dashboard token";
    tokenInput.removeAttribute("aria-invalid");
    root.classList.remove("view-only");
  });
  tokenInput?.addEventListener("input", () => tokenInput.setCustomValidity(""));

  function refuseToken(sentToken) {
    if (sentToken !== token) return;
    token = "";
    try {
      if (localStorage.getItem(tokenKey) === sentToken) localStorage.removeItem(tokenKey);
    } catch {
      // The current page can still be locked when storage is unavailable.
    }
    root.classList.add("view-only");
    tokenInput.value = "";
    tokenInput.placeholder = "Token refused";
    tokenInput.setAttribute("aria-invalid", "true");
    tokenInput.focus();
  }

  function elapsed(seconds) {
    const pad = value => String(value).padStart(2, "0");
    if (seconds < 60) return seconds + "s";
    if (seconds < 3600) return Math.floor(seconds / 60) + "m " + pad(seconds % 60) + "s";
    return Math.floor(seconds / 3600) + "h " + pad(Math.floor(seconds / 60) % 60) + "m";
  }

  function readingClock(ms) {
    const zone = offline.dataset.zone;
    if (zone) {
      try {
        return new Intl.DateTimeFormat("en-GB", {
          timeZone: zone, hourCycle: "h23", hour: "2-digit", minute: "2-digit", second: "2-digit"
        }).format(ms);
      } catch {
        // Use the daemon's offset when its zone is absent from the browser's time zone database.
      }
    }
    return new Date(ms + Number(offline.dataset.offset) * 1000).toISOString().slice(11, 19);
  }

  function tick() {
    const now = Date.now();
    if (lost) {
      if (Number.isFinite(sample)) {
        const label = offline.querySelector("[data-offline-label]");
        const text = "Offline · " + Math.max(0, Math.floor((now - sample) / 1000)) + " s";
        if (label.textContent !== text) label.textContent = text;
      }
      return;
    }
    for (const time of document.querySelectorAll("time[datetime][data-tick]")) {
      const start = Date.parse(time.dateTime);
      if (Number.isFinite(start)) {
        time.textContent = (time.dataset.tickPrefix || "") + elapsed(Math.max(0, Math.floor((now - start) / 1000)));
      }
    }
  }

  function contact(online, since) {
    if (Number.isFinite(since)) sample = since;
    lost = !online;
    root.classList.toggle("offline", lost);
    offline.hidden = online;
    if (lost && Number.isFinite(sample)) {
      offline.querySelector("[data-offline-last]").textContent = "last reading " + readingClock(sample) + " · retrying";
    }
    tick();
  }

  function openFeed() {
    const params = new URLSearchParams(location.search);
    params.set("view", decodeURIComponent(location.pathname));
    const source = new EventSource("/events?" + params);
    feed = source;
    receivedReading = false;
    source.addEventListener("regions", event => {
      const reading = JSON.parse(event.data);
      if (live.hasAttribute("data-reload-on-contact")) {
        location.reload();
        return;
      }
      receivedReading = true;
      contact(true, Date.parse(reading.sampled_at));
      for (const {id, html} of reading.regions) {
        if (regionHtml.get(id) === html) continue;
        const region = [...document.querySelectorAll("[data-region]")].find(element => element.dataset.region === id);
        if (region) {
          if (region.outerHTML !== html) region.outerHTML = html;
          regionHtml.set(id, html);
        }
      }
      settleWrites();
      echo();
      tick();
    });
    source.addEventListener("contact", event => {
      const {state, since} = JSON.parse(event.data);
      contact(state === "ok", state === "ok" || receivedReading || !Number.isFinite(sample) ? Date.parse(since) : NaN);
    });
    source.addEventListener("error", () => {
      if (feed !== source) return;
      contact(false);
      if (source.readyState === EventSource.CLOSED) {
        setTimeout(() => {
          if (feed === source) openFeed();
        }, 2000);
      }
    });
    source.addEventListener("toast", event => toast(JSON.parse(event.data).html, true));
  }

  function toast(content, markup = false) {
    if (!toasts) return;
    const item = document.createElement("div");
    item.className = markup ? "toast-item" : "toast-item message";
    if (markup) {
      item.innerHTML = content;
    } else {
      item.textContent = content;
    }
    toasts.append(item);
    setTimeout(() => item.remove(), 5000);
  }

  function setMenu(menuRoot, open, restoreFocus = false) {
    const toggle = menuRoot.querySelector("[data-menu-toggle]");
    menuRoot.querySelector("[data-menu]").hidden = !open;
    toggle.setAttribute("aria-expanded", String(open));
    if (restoreFocus) toggle.focus();
  }

  function chooseDuration(button) {
    const group = button.closest("[data-duration-group]");
    const duration = button.dataset.duration;
    for (const option of group.querySelectorAll("[data-duration]")) {
      option.setAttribute("aria-pressed", String(option === button));
    }
    group.querySelector("[name=for_ms]").value = duration === "until" ? "" : duration;
    const until = group.querySelector("[name=until]");
    until.hidden = until.disabled = duration !== "until";
    until.required = duration === "until";
    if (!until.hidden) until.focus();
    echo();
  }

  function durationSource(control) {
    const id = control.dataset.durationSource;
    return id ? document.getElementById(id) : null;
  }

  function fields(control, source) {
    const entries = control instanceof HTMLFormElement ? [...new FormData(control)] : [];
    if (source) {
      for (const input of source.querySelectorAll("input[name]:enabled")) entries.push([input.name, input.value]);
    }
    return entries;
  }

  function argsFor(control, stepper) {
    const args = JSON.parse(control.dataset.args || "{}");
    if (!args || typeof args !== "object" || Array.isArray(args)) throw new Error("Invalid arguments");
    const source = durationSource(control);
    for (const [name, value] of fields(control, source)) {
      if (value === "" && (name === "for_ms" || name === "until")) continue;
      if (["threads", "for_ms", "runs", "seed"].includes(name) && value !== "") {
        args[name] = Number(value);
      } else {
        args[name] = value;
      }
    }
    if (stepper) {
      const key = stepper.dataset.key || "threads";
      const next = Number(args[key]) + Number(stepper.dataset.step);
      const minimum = Number(stepper.dataset.min ?? 1);
      const maximum = Number(stepper.dataset.max ?? Number.MAX_SAFE_INTEGER);
      if (!Number.isSafeInteger(next) || next < minimum || next > maximum) return null;
      args[key] = next;
    }
    return args;
  }

  function command(control) {
    if (!control) return "";
    const base = control.dataset.cmd;
    if (control.dataset.op !== "profile_use" && control.dataset.op !== "hold_threads") return base;
    const args = pending.get(keyFor(control))?.args || argsFor(control);
    const duration = args.until ? " --until " + args.until
      : args.for_ms ? " --for " + (args.for_ms / 3600000) + "h" : "";
    if (control.dataset.durationSource) return base + duration;
    if (control.matches("form.hold-form")) {
      const purpose = args.purpose || "";
      const word = /^[\w.-]+$/.test(purpose) ? purpose : "'" + purpose.replace(/'/g, "'\"'\"'") + "'";
      return "aspc hold threads " + (args.threads || 1) + " --purpose " + word + duration;
    }
    return base;
  }

  function echo() {
    if (!echoes) return;
    const hoveredControl = hovered?.isConnected ? hovered : null;
    const control = hoveredControl || document.activeElement?.closest("[data-cmd]");
    let text = control?.dataset.cmd || "";
    try {
      text = command(control);
    } catch {
      // A malformed operation can still show its declared command.
    }
    echoes.textContent = text || echoes.dataset.default || "";
    echoes.hidden = !echoes.textContent;
  }

  function keyFor(control) {
    return JSON.stringify([control.dataset.op, control.dataset.args, control.dataset.cmd]);
  }

  function disable(control, write) {
    const inputs = control.matches("form") ? Array.from(control.elements) : [control, ...control.querySelectorAll("button[data-step]")];
    for (const input of inputs) {
      if ("disabled" in input && !input.disabled) {
        input.disabled = true;
        write.disabled.push(input);
      }
    }
  }

  function settleWrites() {
    for (const [key, write] of pending) {
      if (!write.waiting) continue;
      for (const input of write.disabled) input.disabled = false;
      pending.delete(key);
    }
    for (const control of document.querySelectorAll("[data-op]")) {
      const write = pending.get(keyFor(control));
      if (write) disable(control, write);
    }
  }

  function awaitReading() {
    if (renewal !== undefined) return;
    // An unchanged snapshot may never send a regions event. A new stream starts with a full reading.
    renewal = setTimeout(() => {
      renewal = undefined;
      if (feed && [...pending.values()].some(write => write.waiting)) {
        feed.close();
        openFeed();
      }
    }, 2500);
  }

  async function post(control, stepper) {
    const op = control.dataset.op;
    const key = keyFor(control);
    if (!token || pending.has(key) || control.disabled) return;
    let args;
    try {
      args = argsFor(control, stepper);
    } catch {
      toast("Invalid control");
      return;
    }
    if (!args) return;
    const source = durationSource(control);
    if (source && !source.querySelector("[name=until]").reportValidity()) return;
    const write = {args, disabled: [], waiting: false};
    pending.set(key, write);
    disable(control, write);
    const sentToken = token;
    try {
      const response = await fetch("/api/" + encodeURIComponent(op), {
        method: "POST",
        headers: {"Content-Type": "application/json", Authorization: "Bearer " + sentToken},
        body: JSON.stringify(args)
      });
      if (response.status === 401 || response.status === 403) {
        refuseToken(sentToken);
      } else if (response.status === 409) {
        toast((args.id ? args.id + " " : "") + "cancel too late");
      } else if (response.status === 504) {
        toast("No answer");
      } else if (!response.ok) {
        const error = await response.json().catch(() => ({}));
        toast(error.message || "Change refused");
      }
    } catch {
      toast("No answer");
    } finally {
      write.waiting = true;
      awaitReading();
    }
  }

  async function copy(value) {
    if (navigator.clipboard) {
      try {
        await navigator.clipboard.writeText(value);
        return;
      } catch {
        // The selection fallback also works when the Clipboard API denies permission.
      }
    }
    const previous = document.activeElement;
    const input = document.createElement("textarea");
    input.className = "clipboard-source";
    input.value = value;
    input.readOnly = true;
    document.body.append(input);
    input.select();
    document.execCommand("copy");
    input.remove();
    previous?.focus({preventScroll: true});
  }

  document.addEventListener("submit", event => {
    const form = event.target.closest("form[data-op]");
    if (form) {
      event.preventDefault();
      post(form);
    }
  });

  document.addEventListener("click", event => {
    const target = event.target;
    const menuRoot = target.closest("[data-menu-root]");
    for (const menu of document.querySelectorAll("[data-menu-root]")) {
      if (menu !== menuRoot) setMenu(menu, false);
    }
    const toggle = target.closest("[data-menu-toggle]");
    if (toggle) setMenu(menuRoot, toggle.getAttribute("aria-expanded") !== "true");
    const duration = target.closest("[data-duration]");
    if (duration) chooseDuration(duration);

    const copyTarget = target.closest("[data-copy]");
    if (copyTarget) {
      event.preventDefault();
      copy(copyTarget.dataset.copy);
      return;
    }
    const stepper = target.closest("[data-step]");
    const control = target.closest("[data-op]");
    if (control && (!control.matches("form") || stepper)) {
      event.preventDefault();
      post(control, stepper);
    }
  });

  document.addEventListener("keydown", event => {
    if (event.key === "Escape") {
      const toggle = document.querySelector('[data-menu-toggle][aria-expanded="true"]');
      if (toggle) {
        event.preventDefault();
        setMenu(toggle.closest("[data-menu-root]"), false, true);
      }
    }
    if (event.key.toLowerCase() === "c" && !event.ctrlKey && !event.metaKey && !event.altKey
        && !event.target.closest("input, textarea, select, [contenteditable]")) {
      const target = event.target.closest("[data-copy]");
      const value = target ? target.dataset.copy : echoes?.textContent;
      if (value) {
        event.preventDefault();
        copy(value);
      }
    }
  });

  document.addEventListener("mouseover", event => {
    hovered = event.target.closest("[data-cmd]");
    echo();
  });
  document.addEventListener("mouseout", event => {
    hovered = event.relatedTarget instanceof Element ? event.relatedTarget.closest("[data-cmd]") : null;
    echo();
  });
  document.addEventListener("focusin", () => {
    hovered = null;
    echo();
  });
  document.addEventListener("focusout", () => queueMicrotask(echo));
  document.addEventListener("input", echo);

  if (live) {
    openFeed();
    setInterval(tick, 1000);
  }
})();
