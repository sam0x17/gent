// Gallery gestures live in the trusted shell. The temporary list covers the
// visible scrollport without moving or resizing any published document.
window.gentDashboardOrder = (list, move, announce) => {
  const {el, button} = window.gentUI;
  const bay = list.parentElement;
  let gesture = null, panel = null, slots = [], target = -1, source = null, tick = 0;
  let originalOrder = [], sourceIndex = -1;
  let previewColumns = 1;
  let suppressClick = false;
  // A finite gallery page hides off-page cards in place. Moves use global order.
  const cards = () => Array.from(list.children);
  const title = node => node.querySelector("h2").textContent;
  function columnCount() {
    if (!document.body.matches(".dashboard-fullscreen,.named-grid")) return 1;
    const tracks = getComputedStyle(list).gridTemplateColumns.split(/\s+/);
    return Math.max(1, tracks.filter(track => parseFloat(track) > 0).length);
  }
  const gridChanges = new MutationObserver(() => { if (panel) position(); });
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
    const columns = columnCount();
    if (columns !== previewColumns) {
      previewColumns = columns;
      panel.classList.toggle("board-order-grid", columns > 1);
      panel.style.gridTemplateColumns = columns > 1 ? `repeat(${columns}, minmax(0, 1fr))` : "";
      if (!gesture) slots[target]?.scrollIntoView({block:"nearest"});
    }
  }

  function choose(index) {
    if (target === index) return;
    target = index;
    // Keep the hit boxes fixed while showing the order that a drop would save.
    const preview = originalOrder.slice();
    const [dragged] = preview.splice(sourceIndex, 1);
    preview.splice(index < 0 ? sourceIndex : index, 0, dragged);
    preview.forEach(({agent, label, publisher}, i) => {
      const slot = slots[i];
      const selected = i === index;
      if (slot.dataset.agent === agent && slot.hasAttribute("data-dragged") === selected) return;
      slot.dataset.agent = agent;
      slot.toggleAttribute("data-dragged", selected);
      slot.querySelector("strong").textContent = label;
      slot.querySelector(".board-publisher").textContent = publisher;
      const action = selected ? "Preview position " : "Move to position ";
      slot.title = action + (i+1) + " of " + slots.length + ": " + label + ", " + publisher;
      slot.setAttribute("aria-label", slot.title);
    });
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
    gridChanges.disconnect();
    window.removeEventListener("resize", position);
    window.removeEventListener("scroll", position, true);
    bay.removeAttribute("aria-hidden");
    bay.inert = false;
    panel.remove();
    panel = null;
    slots = [];
    originalOrder = [];
    sourceIndex = -1;
    previewColumns = 1;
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
    sourceIndex = from;
    originalOrder = order.map(card => ({
      agent: card.dataset.agent, label: title(card), publisher: card.querySelector(".board-publisher").textContent
    }));
    slots = order.map((_, i) => {
      const slot = button("", () => finish(i), "board-order-slot");
      slot.append(el("span", String(i+1), "board-order-number"), el("strong"), el("span", "", "board-publisher"));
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
    gridChanges.observe(list, {attributes:true, attributeFilter:["style","class"]});
    gridChanges.observe(document.body, {attributes:true, attributeFilter:["class"]});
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
    const columns = columnCount();
    const rowStart = index - index % columns;
    switch (key) {
      case "ArrowLeft": return Math.max(columns === 1 ? 0 : rowStart, index-1);
      case "ArrowRight": return columns > 1 && index+1 === rowStart+columns ? index : Math.min(count-1, index+1);
      case "ArrowUp": return rowStart === 0 ? index : index-columns;
      case "ArrowDown": return rowStart+columns >= count ? index : Math.min(count-1, index+columns);
      case "Home": return 0;
      case "End": return count-1;
      default: return null;
    }
  }

  function hit() {
    const hit = document.elementFromPoint(gesture.x, gesture.y);
    const slot = hit?.closest(".board-order-slot");
    if (hit === panel) {
      if (previewColumns > 1) {
        // Split gutters at their midpoints. Empty cells in the final row
        // resolve to the final occupied position.
        const first = slots[0].getBoundingClientRect();
        const style = getComputedStyle(panel);
        const dx = parseFloat(style.columnGap), dy = parseFloat(style.rowGap);
        const columns = previewColumns;
        const row = Math.max(0, Math.min(Math.ceil(slots.length/columns)-1,
          Math.floor((gesture.y-first.top+dy/2)/(first.height+dy))));
        const col = Math.max(0, Math.min(columns-1,
          Math.floor((gesture.x-first.left+dx/2)/(first.width+dx))));
        choose(Math.min(slots.length-1, row*columns+col));
        return;
      }
      // The narrow gaps between slots are valid destinations as well.
      const next = slots.findIndex(row => row.getBoundingClientRect().bottom >= gesture.y);
      choose(next < 0 ? slots.length-1 : next);
    } else choose(slots.indexOf(slot));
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
    const control = event.target.closest("button, select");
    if (!node?.dataset.agent || event.button !== 0 || event.ctrlKey || !event.isPrimary ||
        (control && !control.matches(".board-move, .board-toggle"))) return;
    // Stop WebKit's native selection before the first movement, then give the
    // pressed control the focus it would normally receive from the mouse.
    event.preventDefault();
    (control || bar.querySelector(".board-toggle")).focus({preventScroll:true});
    if (cards().length < 2) return;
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
