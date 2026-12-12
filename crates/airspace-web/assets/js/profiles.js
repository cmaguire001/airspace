(() => {
  "use strict";

  const root = document.documentElement;
  const revertAfter = 4000;
  const reverts = new WeakMap();

  function word(value) {
    return /^[\w.,-]+$/.test(value) ? value : "'" + value.replace(/'/g, "'\"'\"'") + "'";
  }

  function format(cpus) {
    const parts = [];
    for (let index = 0; index < cpus.length;) {
      let end = index;
      while (end + 1 < cpus.length && cpus[end + 1] === cpus[end] + 1) end++;
      parts.push(end === index ? String(cpus[index]) : cpus[index] + "-" + cpus[end]);
      index = end + 1;
    }
    return parts.join(",");
  }

  function cellsOf(pick) {
    return [...pick.querySelectorAll("[data-cpu]")];
  }

  function checked(cell) {
    return cell.getAttribute("aria-checked") === "true";
  }

  function setChecked(cell, on) {
    cell.setAttribute("aria-checked", String(on));
    cell.classList.toggle("kept", on);
    cell.classList.toggle("free", !on);
  }

  function publish(pick) {
    const value = format(cellsOf(pick).filter(checked).map(cell => Number(cell.dataset.cpu)));
    const args = JSON.parse(pick.dataset.args);
    // The daemon rejects empty text as a TOML value; a quoted empty string is accepted.
    const sent = value || '""';
    args.value = sent;
    pick.dataset.args = JSON.stringify(args);
    pick.dataset.cmd = "aspc config set " + word(args.key) + " " + word(sent);
    pick.querySelector(".cpu-list").textContent = value || "none";
  }

  function scheduleRevert(pick) {
    clearTimeout(reverts.get(pick));
    reverts.set(pick, setTimeout(() => {
      if (!pick.isConnected) return;
      const saved = pick.savedCells;
      cellsOf(pick).forEach((cell, index) => setChecked(cell, saved[index]));
      publish(pick);
    }, revertAfter));
  }

  function toggle(cell) {
    const pick = cell.closest(".cpupick");
    if (!pick || root.classList.contains("view-only")) return;
    pick.savedCells ??= cellsOf(pick).map(checked);
    setChecked(cell, !checked(cell));
    publish(pick);
    scheduleRevert(pick);
  }

  function focusCell(cell, from) {
    from.tabIndex = -1;
    cell.tabIndex = 0;
    cell.focus();
  }

  document.addEventListener("click", event => {
    const cell = event.target.closest?.("[data-cpu]");
    if (cell) toggle(cell);
  }, true);

  document.addEventListener("keydown", event => {
    const cell = event.target.closest?.("[data-cpu]");
    if (!cell || event.ctrlKey || event.metaKey || event.altKey) return;
    const cells = cellsOf(cell.closest(".cpupick"));
    const index = cells.indexOf(cell);
    const target = {
      ArrowRight: cells[(index + 1) % cells.length],
      ArrowDown: cells[(index + 1) % cells.length],
      ArrowLeft: cells[(index + cells.length - 1) % cells.length],
      ArrowUp: cells[(index + cells.length - 1) % cells.length],
      Home: cells[0],
      End: cells[cells.length - 1]
    }[event.key];
    if (target) {
      event.preventDefault();
      focusCell(target, cell);
    } else if (event.key === " " || event.key === "Enter") {
      event.preventDefault();
      cell.dispatchEvent(new MouseEvent("click", {bubbles: true, cancelable: true}));
    }
  });

  function prepare(form, name) {
    const args = JSON.parse(form.dataset.args);
    args.key = "profiles." + (name || "{name}") + ".new_work";
    form.dataset.args = JSON.stringify(args);
    form.dataset.cmd = name
      ? "aspc config set " + word(args.key) + " " + args.value
      : "aspc config set profiles.{name}.new_work " + args.value;
  }

  function exists(name) {
    return [...document.querySelectorAll("[data-profile]")].some(link => link.dataset.profile === name);
  }

  document.addEventListener("input", event => {
    const form = event.target.closest?.("form.new-profile");
    if (!form) return;
    const input = event.target;
    input.setCustomValidity("");
    prepare(form, input.value);
  }, true);

  document.addEventListener("submit", event => {
    const form = event.target.closest?.("form.new-profile");
    if (!form) return;
    const input = form.querySelector("input");
    if (exists(input.value)) {
      event.preventDefault();
      event.stopImmediatePropagation();
      input.setCustomValidity("Profile exists");
      input.reportValidity();
      return;
    }
    prepare(form, input.value);
  }, true);
})();
