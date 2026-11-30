// Controls shared by the trusted presenter pages. Supervisor data is always text.
window.gentUI = (() => {
  const byId = id => document.getElementById(id);
  function el(tag, text, className) {
    const node = document.createElement(tag);
    if (text != null) node.textContent = String(text);
    if (className) node.className = className;
    return node;
  }
  let bridgeSequence = 0, lastBridgeResult = 0;
  function notice(id, message, error = false, sequence) {
    if (id === "bridge-error") {
      const order = sequence ?? ++bridgeSequence;
      if (order < lastBridgeResult) return;
      lastBridgeResult = order;
    }
    const field = byId(id);
    delete field.dataset.readError;
    delete field.dataset.queuedRename;
    delete field.dataset.queuedUnregister;
    field.textContent = message || "";
    field.hidden = !message;
    field.classList.toggle("error", error);
  }
  function readNotice(id, error) {
    const field = byId(id);
    if (error) {
      notice(id, error, true);
      field.dataset.readError = "true";
    } else if (field.dataset.readError) {
      notice(id, "");
    }
  }
  function send(request) {
    const sequence = ++bridgeSequence;
    return window.gent.send(request).then(reply => {
      notice("bridge-error", "", false, sequence);
      return reply;
    }, () => {
      notice("bridge-error", "Gent Desktop could not reach its supervisor.", true, sequence);
      throw new Error("Supervisor unavailable");
    });
  }
  function request(op, fields) { return send({ op, ...fields }); }
  function button(title, run, style) {
    const b = el("button", title, style);
    b.type = "button";
    b.addEventListener("click", run);
    return b;
  }
  const refreshIcon = document.createElement("template");
  refreshIcon.innerHTML = '<svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 5v6h-6"/><path d="M19.5 10A8 8 0 1 0 18 17"/></svg>';
  function addRefreshIcon(control) {
    control.append(refreshIcon.content.cloneNode(true));
  }
  return {byId,el,notice,readNotice,send,request,button,addRefreshIcon};
})();
