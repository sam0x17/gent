// A verified native card is the only source of private controls. A chat
// message, a dashboard or a user-defined form cannot create one.
window.gentPrivateEntry = (api, invalidate, link) => {
  const { el } = window.gentUI;
  const { icon } = window.gentIcons;
  const { send, root, scope, refresh } = api;
  const pending = new Set();
  const mounted = new Map();
  const live = card => card.expires_at * 1000 > Date.now();
  const canEnter = m => m.secret_entry.state === "pending" && live(m.secret_entry) &&
    !m.secret_entry.submitted && !pending.has(m.id);
  const endpoint = e => e.chat_name + " on " + e.node_name;
  const same = (a, b) => a.chat_id === b.chat_id && a.node_id === b.node_id &&
    a.generation === b.generation && a.node_name === b.node_name && a.chat_name === b.chat_name;
  const valid = s => s.length <= 32768 && !!s.trim() && !/[^\x20-\x7e]/.test(s);

  function clear() {
    for (const item of mounted.values()) item.clear?.();
  }
  window.addEventListener("blur", clear);
  window.addEventListener("pagehide", clear);
  document.addEventListener("visibilitychange", () => { if (document.hidden) clear(); });

  function retire(item, label) {
    item.clear?.();
    mounted.delete(item.box);
    visible.unobserve(item.box);
    item.box.replaceChildren(el("span", label, "muted"));
  }
  // Review only cards that scroll into view. A restored row must have a
  // fresh binding before accepting input, even on a cached Inbox page.
  const visible = new IntersectionObserver(entries => {
    for (const entry of entries) {
      const item = mounted.get(entry.target);
      if (!entry.isIntersecting || !item) continue;
      visible.unobserve(item.box);
      void review(item);
    }
  });
  function sweep() {
    for (const item of mounted.values()) {
      if (!item.box.isConnected || item.inbox !== scope()) retire(item, "");
      else if (!live(item.m.secret_entry)) retire(item, "Expired");
      else if (root.hidden || !api.focused()) item.clear?.();
    }
  }
  setInterval(sweep, 500);

  function control(m, parent) {
    const card = m.secret_entry;
    const box = el("div", null, "private-line");
    parent.append(box);
    if (!canEnter(m) || !window.gent?.sealEntry) {
      if (card.recipient) box.append(el("span", "For " + endpoint(card.recipient)));
      if (card.state === "pending") {
        box.append(el("span", !live(card) ? "Expired" : pending.has(m.id) || card.submitted
          ? "•••••••• · Awaiting confirmation" : "Open Gent Desktop to enter privately."));
      } else if (card.state === "unavailable") box.append(el("span", "Private entry unavailable"));
      return;
    }
    box.className = "private-entry";
    box.setAttribute("role", "group");
    box.setAttribute("aria-label", "Gent Secrets");
    const item = {m, box, inbox:scope()};
    mounted.set(box, item);
    box.append(el("span", "Checking private request…", "muted"));
    visible.observe(box);
  }

  const current = item => mounted.get(item.box) === item && item.box.isConnected &&
    scope() === item.inbox && canEnter(item.m);

  async function review(item) {
    if (!current(item)) return;
    const {m, box} = item, card = m.secret_entry;
    try {
      const { ready, binding, expires_at, prompt } = await send({ secret_review: { id:m.id } });
      if (!current(item)) return;
      if (!binding || expires_at !== card.expires_at || ready.request_id !== card.request_id ||
          ready.purpose !== card.purpose || !same(ready.collector, card.collector) ||
          !same(ready.recipient, card.recipient)) throw Error();
      // Inserting the controls grows a row without resizing the feed.
      // Keep a reader already at the latest message pinned to its field.
      const feed = box.closest(".feed");
      const atEnd = feed && feed.scrollHeight - feed.scrollTop - feed.clientHeight < 32;
      render(item, ready, binding, prompt);
      if (atEnd) feed.scrollTop = feed.scrollHeight;
    } catch {
      if (current(item)) box.replaceChildren(el("span", "Couldn’t verify this request.", "muted"),
        api.button("Check again", () => review(item)));
    }
  }

  function render(item, ready, binding, prompt) {
    const {m, box, inbox} = item;
    const {collector, recipient} = ready;
    const direct = recipient.chat_id !== collector.chat_id;
    const heading = el("div", null, "private-heading");
    heading.append(icon("lock", 15), el("strong", "Private entry"),
      el("span", "Until " + new Date(m.secret_entry.expires_at * 1000).toLocaleTimeString()));
    box.replaceChildren(heading);
    if (prompt?.message) box.append(el("p", prompt.message, "private-instructions"));
    if (prompt?.url) {
      const url = new URL(prompt.url);
      if (url.protocol !== "https:" || url.username || url.password) throw Error();
      const action = link(url.href, false);
      action.dir = "ltr";
      action.append(el("bdi", url.host), icon("arrow-up-right", 15));
      box.append(action);
    }
    const route = el("details");
    const summary = el("summary");
    summary.append(direct ? "Send to " : "Save for ", el("bdi", endpoint(recipient)));
    route.append(summary, el("div", "Requested by " + endpoint(collector)),
      el("div", collector.chat_id));
    if (direct) route.append(el("div", "Destination · " + recipient.chat_id));
    route.append(el("div", "Request · " + ready.request_id.slice(-12)));
    box.append(route, el("p", "Only continue if you requested this. The destination OS user can read the private file.", "muted"));

    const field = el("input");
    field.type = "password";
    field.autocomplete = "off";
    field.spellcheck = false;
    field.autocapitalize = "off";
    field.setAttribute("autocorrect", "off");
    field.setAttribute("aria-label", "Private value");
    field.placeholder = "Private value";
    const hint = el("p", "", "private-error");
    hint.setAttribute("role", "status");
    const input = el("div", null, "private-input");
    const submit = api.button(direct ? "Encrypt and send" : "Save privately", submitValue, "primary");
    const reset = el("button", "Clear");
    reset.type = "button";
    reset.onclick = () => { clearField(); field.focus(); };
    input.append(field, reset, submit);
    box.append(input, hint);

    function clearField() {
      field.value = "";
      hint.textContent = "";
      reset.disabled = submit.disabled = true;
    }
    item.clear = clearField;
    clearField();
    function invalid() {
      clearField();
      hint.textContent = "Use one line of printable ASCII, up to 32 KiB.";
    }
    // Password controls silently strip pasted newlines. Reject the whole paste.
    field.onpaste = event => {
      if (!valid(event.clipboardData?.getData("text/plain") || "")) {
        event.preventDefault();
        invalid();
      }
    };
    field.oninput = () => {
      if (!current(item) || !api.focused() || root.hidden) return clearField();
      if (field.value && !/^[\x20-\x7e]{1,32768}$/.test(field.value)) return invalid();
      hint.textContent = "";
      reset.disabled = !field.value;
      submit.disabled = !valid(field.value);
    };
    field.onkeydown = event => {
      if (event.key === "Escape") clearField();
      if (event.key === "Escape" || event.key === "Enter") {
        event.preventDefault();
        event.stopPropagation();
      }
    };
    field.oncut = field.oncopy = field.ondrop = field.ondragstart = event => event.preventDefault();
    box.addEventListener("focusout", event => {
      if (event.relatedTarget && !box.contains(event.relatedTarget)) clearField();
    });

    async function submitValue() {
      if (!current(item) || root.hidden || !api.focused()) return clearField();
      if (!valid(field.value)) return invalid();
      pending.add(m.id);
      try {
        // No draft, ordinary reply, storage or automatic retry. Clear before
        // awaiting native sealing and submit only the sealed response.
        const sealed = window.gent.sealEntry(ready.public_key, field.value);
        clearField();
        field.disabled = true;
        const armor = await sealed;
        if (inbox !== scope() || !live(m.secret_entry)) throw Error();
        await send({secret_submit:{id:m.id, binding, armor}});
        retire(item, "•••••••• · Awaiting confirmation");
      } catch {
        pending.delete(m.id);
        clearField();
        if (current(item)) {
          box.replaceChildren(el("span", "Private entry unconfirmed. Check status before trying again.", "muted"),
            api.button("Check again", () => review(item)));
        }
      } finally {
        invalidate();
        void refresh().catch(api.fail);
      }
    }
  }

  function removed(ids) {
    for (const id of ids) pending.delete(id);
    for (const item of mounted.values()) if (ids.has(item.m.id)) retire(item, "");
  }
  function reconcile(messages) {
    const finished = new Set(messages.filter(m => !m.secret_entry ||
      m.secret_entry.state !== "pending" || m.secret_entry.submitted).map(m => m.id));
    removed(finished);
  }
  return { control, reconcile, removed, clear };
};
