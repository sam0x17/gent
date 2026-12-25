// Only the native Inbox can review signed requests. Nothing in chat text,
// dashboard markup or a user-defined form can turn into a private field.
window.gentPrivateEntry = (api, invalidate) => {
  const { el } = window.gentUI;
  const { send, root, scope, refresh } = api;
  const pending = new Set();
  let busy = false, active;
  const live = card => card.expires_at * 1000 > Date.now();
  const canEnter = m => m.secret_entry.state === "pending" && live(m.secret_entry) &&
    !m.secret_entry.submitted && !pending.has(m.id);
  const endpoint = e => e.chat_name + " on " + e.node_name;
  const same = (a, b) => a.chat_id === b.chat_id && a.node_id === b.node_id &&
    a.generation === b.generation && a.node_name === b.node_name && a.chat_name === b.chat_name;
  const valid = s => s.length <= 32768 && !!s.trim() && !/[^\x20-\x7e]/.test(s);

  function control(m, parent) {
    const card = m.secret_entry;
    const line = el("div", null, "private-line");
    if (card.recipient) line.append(el("span", "For " + endpoint(card.recipient)));
    if (canEnter(m) && window.gent?.sealEntry) {
      line.append(api.button("Enter privately", () => open(m), "private-open"));
      line.append(el("small", "Until " + new Date(card.expires_at * 1000).toLocaleTimeString()));
    } else if (card.state === "pending") {
      line.append(el("span", !live(card) ? "Expired" : pending.has(m.id) || card.submitted
        ? "•••••••• · Awaiting confirmation" : "Open Gent Desktop to enter privately."));
    } else if (card.state === "unavailable") line.append(el("span", "Private entry unavailable"));
    parent.append(line);
  }
  async function open(m) {
    if (busy || active || !canEnter(m)) return;
    const inbox = scope(), card = m.secret_entry;
    busy = true;
    try {
      const { ready, binding, expires_at } = await send({ secret_review: { id: m.id } });
      if (root.hidden || inbox !== scope() || !api.focused()) return;
      if (!live(card) || expires_at !== card.expires_at || ready.request_id !== card.request_id ||
          ready.purpose !== card.purpose || !same(ready.collector, card.collector) ||
          !same(ready.recipient, card.recipient)) throw Error("Request changed. Refresh Inbox.");
      prompt(m, ready, binding, inbox);
    } finally {
      busy = false;
    }
  }
  function prompt(m, ready, binding, inbox) {
    const dialog = el("dialog", null, "private-prompt");
    const { collector, recipient } = ready;
    const direct = recipient.chat_id !== collector.chat_id;
    dialog.setAttribute("aria-label", "Gent Secrets");
    const field = el("input");
    field.type = "password";
    field.autocomplete = "off";
    field.spellcheck = false;
    field.autocapitalize = "off";
    field.setAttribute("autocorrect", "off");
    field.setAttribute("aria-label", "Private value");
    field.placeholder = "Private value";
    const hint = el("p", "Only continue if you asked this chat for private entry.", "muted");
    hint.setAttribute("role", "status");
    const invalid = () => {
      field.value = "";
      hint.textContent = "Use one line of printable ASCII, up to 32 KiB.";
      hint.className = "error";
    };
    // Password controls silently strip pasted line breaks. Reject instead.
    field.onpaste = event => {
      if (!valid(event.clipboardData?.getData("text/plain") || "")) {
        event.preventDefault();
        invalid();
      }
    };
    field.oninput = () => { if (field.value && !/^[\x20-\x7e]{1,32768}$/.test(field.value)) invalid(); };
    field.oncut = field.oncopy = field.ondrop = field.ondragstart = event => event.preventDefault();
    const validView = () => !root.hidden && scope() === inbox && canEnter(m);
    function close() {
      field.value = "";
      clearInterval(timer);
      window.removeEventListener("blur", close);
      window.removeEventListener("pagehide", close);
      if (dialog.open) dialog.close();
      dialog.remove();
      if (active?.dialog === dialog) active = null;
    }
    const submit = api.button(direct ? "Encrypt and send" : "Save privately", async () => {
      if (!dialog.open || !validView() || !api.focused()) return close();
      if (!valid(field.value)) return invalid();
      pending.add(m.id);
      try {
        // No draft, ordinary submission, retry queue or browser storage.
        // Clear before waiting on either native operation.
        const sealed = window.gent.sealEntry(ready.public_key, field.value);
        close();
        const armor = await sealed;
        if (scope() !== inbox || !live(m.secret_entry)) throw Error();
        await send({ secret_submit: { id: m.id, binding, armor } });
      } catch {
        pending.delete(m.id);
        throw Error("Private entry unconfirmed. Check the request status before trying again.");
      } finally {
        close();
        invalidate();
        void refresh().catch(api.fail);
      }
    }, "primary");
    const actions = api.group(api.button("Cancel", close), submit);
    dialog.append(el("small", "Gent Secrets · " + ready.request_id.slice(-12)),
      el("h2", ready.purpose), el("p", "Requested by " + endpoint(collector)),
      ...(direct ? [el("small", collector.chat_id)] : []),
      el("strong", "Destination · " + endpoint(recipient)), el("small", recipient.chat_id),
      el("p", "Saves a private file readable by the destination OS user. Inbox keeps a masked receipt."),
      field, hint, actions);
    const timer = setInterval(() => { if (!validView()) close(); }, 250);
    active = { id: m.id, dialog, close };
    dialog.oncancel = close;
    window.addEventListener("blur", close);
    window.addEventListener("pagehide", close);
    document.body.append(dialog);
    dialog.showModal();
    field.focus();
  }

  function reconcile(messages) {
    for (const m of messages) {
      if (!m.secret_entry || m.secret_entry.state !== "pending" || m.secret_entry.submitted) {
        pending.delete(m.id);
        if (active?.id === m.id) active.close();
      }
    }
  }
  return { control, reconcile, removed(ids) {
    for (const id of ids) {
      pending.delete(id);
      if (active?.id === id) active.close();
    }
  }};
};
