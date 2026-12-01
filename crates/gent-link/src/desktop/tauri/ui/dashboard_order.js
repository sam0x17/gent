// Gallery gestures live in the trusted shell. The temporary list covers the
// visible scrollport without moving or resizing any published document.
window.gentDashboardOrder = (list, move, announce) => {
  const {el, button} = window.gentUI;
  const bay = list.parentElement;
  let gesture = null, panel = null, slots = [], target = -1, source = null, tick = 0;
  let suppressClick = false;
  const cards = () => Array.from(list.children);
  const title = node => node.querySelector("h2").textContent;
  function nativeReordering(active) {
    window.gent?.setDashboardReordering?.(active).catch(() => {});
  }

  function position() {
    const rect = bay.getBoundingClientRect();
    let left = Math.max(0, rect.left), top = Math.max(0, rect.top);
    let right = Math.min(innerWidth, rect.right), bottom = Math.min(innerHeight, rect.bottom);
    for (let p = bay.parentElement; p; p = p.parentElement) {
      const style = getComputedStyle(p);
      const bounds = p.getBoundingClientRect();
      if (style.overflowY !== "visible") {
        const y = bounds.top + p.clientTop;
        top = Math.max(top, y);
        bottom = Math.min(bottom, y + p.clientHeight);
      }
      if (style.overflowX !== "visible") {
        const x = bounds.left + p.clientLeft;
        left = Math.max(left, x);
        right = Math.min(right, x + p.clientWidth);
      }
    }
    Object.assign(panel.style, {left: left+"px", top: top+"px",
      width: Math.max(0, right-left)+"px", height: Math.max(0, bottom-top)+"px"});
  }

  function choose(index) {
    if (target === index) return;
    if (slots[target]) delete slots[target].dataset.drop;
    target = index;
    if (slots[index]) {
      const from = slots.findIndex(slot => slot.dataset.agent === source.dataset.agent);
      slots[index].dataset.drop = index === from ? "here" : index < from ? "before" : "after";
    }
  }

  function close() {
    // Escape can uncover an iframe underneath a still-pressed pointer. Keep
    // capture on the header until the browser releases it on pointerup/cancel.
    // WebKit needs that pointerup to finish the click on the original header.
    gesture = null;
    cancelAnimationFrame(tick);
    tick = 0;
    source = null;
    if (!panel) return;
    nativeReordering(false);
    window.removeEventListener("resize", position);
    window.removeEventListener("scroll", position, true);
    bay.removeAttribute("aria-hidden");
    bay.inert = false;
    panel.remove();
    panel = null;
    slots = [];
    target = -1;
  }

  function finish(index) {
    const node = source;
    const order = cards();
    const from = order.indexOf(node);
    close();
    if (node?.isConnected) node.querySelector(".board-move").focus({preventScroll:true});
    if (from < 0 || index < 0 || index >= order.length || from === index) return;
    const before = index < from ? order[index] : order[index+1];
    move(node.dataset.agent, before?.dataset.agent ?? null);
  }

  function open(node, keyboard) {
    source = node;
    const order = cards();
    const from = order.indexOf(node);
    panel = el("div", null, "board-order-panel");
    panel.setAttribute("role", "group");
    panel.setAttribute("aria-label", "Move " + title(node));
    slots = order.map((card, i) => {
      const label = title(card), publisher = card.querySelector(".board-publisher").textContent;
      const slot = button("", () => finish(i), "board-order-slot");
      slot.dataset.agent = card.dataset.agent;
      slot.setAttribute("aria-label", (from === i ? "Current position" : "Move to position") +
        " " + (i+1) + " of " + order.length + ": " + label + ", " + publisher);
      slot.append(el("span", String(i+1), "board-order-number"), el("strong", label), el("span", publisher, "board-publisher"));
      if (i === from) slot.dataset.source = "true";
      slot.title = slot.getAttribute("aria-label");
      slot.onfocus = () => choose(i);
      slot.onkeydown = event => {
        const next = keyPosition(event.key, i, order.length);
        if (next == null) return;
        event.preventDefault();
        slots[next].focus();
      };
      return slot;
    });
    panel.append(...slots);
    document.body.append(panel);
    nativeReordering(true);
    position();
    window.addEventListener("resize", position);
    window.addEventListener("scroll", position, true);
    choose(from);
    slots[from].focus({preventScroll:true});
    slots[from].scrollIntoView({block:"nearest"});
    // The captured pointer belongs to the original header until release.
    // Keyboard selection can make the background completely inert.
    if (keyboard) bay.inert = true;
    bay.setAttribute("aria-hidden", "true");
  }

  function keyPosition(key, index, count) {
    switch (key) {
      case "ArrowLeft": case "ArrowUp": return Math.max(0, index-1);
      case "ArrowRight": case "ArrowDown": return Math.min(count-1, index+1);
      case "Home": return 0;
      case "End": return count-1;
      default: return null;
    }
  }

  function hit() {
    const slot = document.elementFromPoint(gesture.x, gesture.y)?.closest(".board-order-slot");
    choose(slots.indexOf(slot));
  }

  function scrollAtEdge() {
    tick = 0;
    if (!panel || !gesture) return;
    const {x,y} = gesture, rect = panel.getBoundingClientRect();
    if (x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom) return;
    const band = Math.min(32, rect.height/5);
    const delta = y < rect.top+band ? y-rect.top-band : Math.max(0, y-rect.bottom+band);
    const old = panel.scrollTop;
    panel.scrollTop += Math.sign(delta)*Math.ceil(Math.abs(delta)/3);
    if (panel.scrollTop !== old) {
      hit();
      tick = requestAnimationFrame(scrollAtEdge);
    }
  }

  list.addEventListener("pointerdown", event => {
    suppressClick = false;
    const bar = event.target.closest(".board-bar");
    const node = bar?.closest(".board-card");
    const control = event.target.closest("button");
    if (!node?.dataset.agent || cards().length < 2 || event.button !== 0 || !event.isPrimary ||
        (control && !control.matches(".board-move, .board-toggle"))) return;
    close();
    const capture = control || bar;
    gesture = {id:event.pointerId, card:node, startX:event.clientX, startY:event.clientY};
    capture.setPointerCapture(event.pointerId);
  });
  list.addEventListener("pointermove", event => {
    if (gesture?.id !== event.pointerId) return;
    gesture.x = event.clientX;
    gesture.y = event.clientY;
    if (!panel) {
      if (Math.hypot(gesture.x-gesture.startX, gesture.y-gesture.startY) < 6) return;
      suppressClick = true;
      open(gesture.card, false);
    }
    hit();
    if (!tick) tick = requestAnimationFrame(scrollAtEdge);
  });
  list.addEventListener("pointerup", event => {
    if (gesture?.id !== event.pointerId) return;
    if (!panel) { close(); return; }
    gesture.x = event.clientX;
    gesture.y = event.clientY;
    hit();
    finish(target);
  });
  for (const type of ["pointercancel", "lostpointercapture"]) {
    list.addEventListener(type, event => { if (gesture?.id === event.pointerId) close(); });
  }
  list.addEventListener("click", event => {
    if (suppressClick && event.detail) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
    suppressClick = false;
  }, true);
  window.addEventListener("blur", close);
  window.addEventListener("gent-message", event => {
    if (panel && event.detail?.dashboard_reorder_cancel === true) finish(-1);
  }, true);
  window.addEventListener("keydown", event => {
    if (!panel || event.key !== "Escape") return;
    event.preventDefault();
    event.stopImmediatePropagation();
    finish(-1);
  }, true);
  document.addEventListener("pointerdown", event => {
    if (panel && !gesture && !panel.contains(event.target)) close();
  }, true);
  document.addEventListener("focusin", event => {
    if (panel && !gesture && !panel.contains(event.target)) close();
  });
  return {
    close,
    activate(node) { open(node, true); },
    key(event, node) {
      const order = cards(), i = order.indexOf(node);
      const index = keyPosition(event.key, i, order.length);
      if (index == null || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
      event.preventDefault();
      source = node;
      finish(index);
    },
    moved(agent) {
      const order = cards(), i = order.findIndex(node => node.dataset.agent === agent);
      if (i >= 0) announce(title(order[i]) + " is at position " + (i+1) + " of " + order.length + ".");
    }
  };
};
