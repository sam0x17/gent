(() => {
  const dashboards = window.gentDashboards;
  const {byId, notice} = window.gentUI;
  const close = byId("close-tray");
  const desktop = byId("open-desktop");
  const content = byId("dashboard-content");
  const loading = byId("tray-loading");
  const status = byId("tray-status");
  const retry = byId("retry-tray");
  let request = null, acknowledgment = null, snapshot = null, slow = null;
  let shown = false, closing = false;
  dashboards.mount(content, {tray: true});

  function reset() {
    clearTimeout(slow);
    content.hidden = true;
    dashboards.visible(false);
    shown = false;
    request = acknowledgment = snapshot = null;
    status.textContent = "Loading dashboards…";
    retry.hidden = true;
    retry.disabled = false;
    loading.hidden = false;
    notice("bridge-error", "");
  }

  function begin(id, ack, focusClose) {
    reset();
    request = id;
    if (focusClose) close.focus({preventScroll: true});
    acknowledgment = window.gent.showPreparedTray(ack);
    acknowledgment.catch(() => {
      if (request === id) notice("bridge-error", "Could not connect to Gent Desktop.", true);
    });
    slow = setTimeout(() => {
      if (request !== id || shown) return;
      retry.hidden = false;
    }, 5000);
  }

  function reveal() {
    clearTimeout(slow);
    shown = true;
    dashboards.visible(true);
    if (snapshot) dashboards.receive(snapshot);
    else dashboards.refresh();
    snapshot = null;
    loading.hidden = true;
    content.hidden = false;
  }

  retry.addEventListener("click", () => {
    if (!request || closing) return;
    const id = request;
    retry.disabled = true;
    window.gent.retryTray(id).catch(() => {
      if (request !== id) return;
      retry.disabled = false;
      notice("bridge-error", "Could not retry loading dashboards.", true);
    });
  });

  function dismiss() {
    if (closing) return;
    closing = true;
    window.gent.closeTray().catch(() => {
      if (!closing) return;
      closing = false;
      notice("bridge-error", "Could not close the dashboard panel.", true);
    });
  }
  close.addEventListener("click", dismiss);
  desktop.addEventListener("click", () => {
    window.gent.openDesktop().catch(() => notice("bridge-error", "Could not open Gent Desktop.", true));
  });
  const titlebar = byId("tray-bar");
  function startMove(event) {
    if (event.button !== 0 || event.ctrlKey || !window.gent || document.body.classList.contains("dashboard-fullscreen")) return;
    if (event.target !== titlebar && !event.target.closest("h1")) return;
    event.preventDefault();
    window.gent.startTrayMove().catch(() => notice("bridge-error", "Could not move the dashboard panel.", true));
  }
  titlebar.addEventListener("mousedown", startMove);
  titlebar.addEventListener("pointerdown", event => {
    if (event.isPrimary && event.pointerType !== "mouse") startMove(event);
  });
  const resizeError = () => notice("bridge-error", "Could not resize the dashboard panel.", true);
  const steps = {ArrowLeft: [-16, 0], ArrowRight: [16, 0], ArrowUp: [0, -16], ArrowDown: [0, 16]};
  for (const grip of byId("tray-grips").querySelectorAll("button")) {
    const edge = grip.dataset.edge;
    const horizontal = edge.includes("left") ? -1 : 0;
    const vertical = edge === "top" ? -1 : edge.includes("bottom") ? 1 : 0;
    const shortcuts = Object.keys(steps).filter(key => steps[key][0] ? horizontal : vertical);
    grip.setAttribute("aria-keyshortcuts", shortcuts.join(" "));
    grip.title = grip.getAttribute("aria-label") + " · drag or use arrow keys";
    grip.disabled = !window.gent;
    const startDrag = () => window.gent.startTrayResize(edge).catch(resizeError);
    // A compositor can consume mouse-up during resize; WebKit still delivers
    // the next mouse-down even if it omits that gesture's pointer-down.
    grip.addEventListener("mousedown", event => {
      if (event.button === 0) startDrag();
    });
    grip.addEventListener("pointerdown", event => {
      if (event.pointerType === "mouse" || !event.isPrimary || event.button !== 0) return;
      event.preventDefault(); // Suppress the compatibility mouse-down for touch and pen.
      startDrag();
    });
    grip.addEventListener("keydown", event => {
      if (!shortcuts.includes(event.key) || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      event.preventDefault();
      const [dx, dy] = steps[event.key];
      window.gent.resizeTrayBy(dx * horizontal, dy * vertical).catch(resizeError);
    });
  }
  window.gentUI.setupDashboardFullscreen();
  window.addEventListener("keydown", event => {
    if (event.key === "Escape" && !event.defaultPrevented && !event.repeat) {
      event.preventDefault();
      dismiss();
    }
  });
  window.addEventListener("gent-message", ({detail: m}) => {
    if (m?.visible === false) {
      closing = false;
      reset();
      if (m.cleared_ack) window.gent.showPreparedTray(m.cleared_ack).catch(() => {});
    } else if (m?.tray_loading) {
      closing = false;
      begin(m.tray_loading, m.shell_ack, m.focus_close);
    } else if (m?.tray_read_failed && m.tray_read_failed === request) {
      clearTimeout(slow);
      status.textContent = "Could not load dashboards.";
      retry.hidden = false;
    } else if (m?.page === "tray_dashboard" && !closing) {
      if (m.request_id) {
        if (m.request_id !== request || shown) return;
        snapshot = m;
        acknowledgment.then(() => {
          if (!closing && snapshot === m) return window.gent.showPreparedTray(request);
        }).catch(() => {
          if (snapshot === m) notice("bridge-error", "Could not display dashboards.", true);
        });
      } else if (shown) dashboards.receive(m);
    } else if (m?.visible === true && !shown && !closing) {
      if (m.request_id ? snapshot && m.request_id === request : !request) reveal();
    }
  });
  if (window.gent) {
    window.gent.ready().catch(() => notice("bridge-error", "Could not connect to Gent Desktop.", true));
  } else {
    close.disabled = desktop.disabled = true;
    notice("bridge-error", "Open this panel from Gent Desktop.", true);
  }
})();
