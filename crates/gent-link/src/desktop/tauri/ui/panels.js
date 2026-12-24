// The separators stay in the grid while the sidebar and inspector refresh.
window.gentPanels = (save, wide, narrow) => {
  const { byId, el } = window.gentUI;
  const body = document.body;
  let drag;

  function panel(id, label, sign, min, limit) {
    const node = byId(id);
    const handle = el("div", null, "panel-divider");
    handle.tabIndex = 0;
    handle.setAttribute("role", "separator");
    handle.setAttribute("aria-orientation", "vertical");
    handle.setAttribute("aria-controls", id);
    handle.setAttribute("aria-label", label);
    handle.setAttribute("aria-valuemin", min);
    handle.title = "Drag or use the arrow keys to resize. Double-click or press Enter to reset.";
    node.after(handle);
    const p = { id, node, handle, min, limit };
    handle.addEventListener("pointerleave", () => handle.classList.remove("released"));
    handle.addEventListener("pointerdown", (e) => {
      if (drag || !e.isPrimary || e.ctrlKey || e.button !== 0) return;
      e.preventDefault();
      handle.setPointerCapture(e.pointerId);
      drag = { p, pointer: e.pointerId, start: e.clientX, width: p.width };
      body.classList.add("resizing");
      handle.classList.add("dragging");
    });
    function move(e) {
      if (e.pointerId === drag?.pointer) preview(p, drag.width + sign * (e.clientX - drag.start));
    }
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", (e) => {
      if (e.pointerId !== drag?.pointer) return;
      move(e);
      finish(true);
    });
    for (const name of ["pointercancel", "lostpointercapture"])
      handle.addEventListener(name, (e) => {
        if (e.pointerId === drag?.pointer) finish(false);
      });
    handle.addEventListener("dblclick", () => commit(p, null));
    handle.addEventListener("keydown", (e) => {
      if (drag || e.altKey || e.ctrlKey || e.metaKey) return;
      const step = sign * (e.shiftKey ? 1 : 10);
      const keys = { ArrowLeft: p.width - step, ArrowRight: p.width + step, Home: min, End: p.max, Enter: null };
      if (!Object.hasOwn(keys, e.key)) return;
      e.preventDefault();
      const value = keys[e.key];
      if (value === null) commit(p, null);
      else {
        const before = p.width;
        preview(p, value);
        if (before !== p.width) commit(p, p.width);
      }
    });
    return p;
  }

  const left = panel("sidebar", "Sidebar width", 1, 176, 480);
  const right = panel("dock", "Right panel width", -1, 268, 640);

  function preview(p, width) {
    p.width = Math.min(p.max, Math.max(p.min, Math.round(width)));
    p.node.style.width = p.width + "px";
    p.handle.setAttribute("aria-valuenow", p.width);
    p.handle.setAttribute("aria-valuetext", p.width + " pixels");
  }

  // Clamp the displayed widths only. Restore the saved sizes when space returns.
  function size(p, available) {
    if (p.handle.hidden || p.saved == null) p.node.style.width = "";
    p.width = 0;
    if (p.handle.hidden) return;
    p.max = Math.min(p.limit, available);
    preview(p, p.saved ?? p.node.offsetWidth);
  }

  function fit() {
    if (drag || body.classList.contains("dashboard-fullscreen")) return;
    left.handle.hidden = left.node.hidden || narrow.matches;
    right.handle.hidden = right.node.hidden || !wide.matches;
    const room = body.clientWidth - byId("rail").offsetWidth - 460;
    size(left, room - (right.handle.hidden ? 0 : right.min));
    size(right, room - left.width);
    // A drag stops at the opposite panel's current edge of the available space.
    left.max = Math.min(left.limit, room - right.width);
    for (const p of [left, right]) {
      if (!p.handle.hidden) p.handle.setAttribute("aria-valuemax", p.max);
    }
  }

  function commit(p, width) {
    p.saved = width;
    fit();
    save({ kind: "resize", panel: p.id, width });
  }

  function finish(keep) {
    if (!drag) return;
    const { p, pointer, width } = drag;
    drag = null;
    body.classList.remove("resizing");
    p.handle.classList.remove("dragging");
    p.handle.classList.add("released");
    p.handle.blur();
    if (p.handle.hasPointerCapture(pointer)) p.handle.releasePointerCapture(pointer);
    if (keep && p.width !== width) commit(p, p.width);
    else fit();
  }

  window.addEventListener("keydown", (e) => {
    if (drag && e.key === "Escape") {
      e.preventDefault();
      finish(false);
    }
  });
  window.addEventListener("blur", () => finish(false));
  function layout() {
    if (drag) finish(false);
    else fit();
  }
  window.addEventListener("resize", layout);
  window.addEventListener("gent-message", ({ detail }) => {
    if (typeof detail?.dashboard_fullscreen === "boolean") layout();
  });
  return {
    layout,
    restore(widths) {
      // A slow initial settings read must not undo an edit made during startup.
      for (const p of [left, right]) {
        if (!widths || p.saved === undefined) p.saved = widths?.[p.id];
      }
      fit();
    },
  };
};
