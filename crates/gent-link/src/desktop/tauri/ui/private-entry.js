// A verified native card is the only source of private controls. A chat
// message, a dashboard or a user-defined form cannot create one.
window.gentPrivateEntry = (api, showReceipt, link) => {
  const { el } = window.gentUI;
  const { icon } = window.gentIcons;
  const { send, root, scope, refresh } = api;
  // Only status lives across redraws. Never retain input or an envelope.
  const pending = new Map();
  const mounted = new Map();
  // One status-only row for this view. Never retain the field, the signed
  // instructions, the private value or the envelope in the activity feed.
  let latest;
  function clearReceipt() {
    latest?.row.remove();
    latest = null;
  }
  function submittedHere(m, job) {
    clearReceipt();
    const row = el("article", null, "post private-receipt");
    row.dataset.own = "true";
    row.dataset.id = "local-" + api.uuid();
    const body = el("div", null, "post-content");
    const head = el("div", null, "post-head");
    const {recipient, collector, purpose} = m.secret_entry;
    const source = m.chat_tag ? "#" + m.chat_tag : m.name;
    const to = recipient.chat_id === collector.chat_id ? source + " on " + recipient.node_name
      : endpoint(recipient) + " via " + source;
    const status = el("small", "Encrypting…");
    status.setAttribute("role", "status");
    head.append(window.gentOwner.label(), api.when({at:Date.now()/1000}),
      el("small", "to " + to), status);
    const mask = el("div", "••••••••", "post-text");
    mask.prepend(icon("lock", 14), " ");
    body.append(el("div", "Gent Secrets · " + purpose, "quote"), head, mask);
    row.append(window.gentIcons.avatar(m.chat, true), body);
    latest = {row, status, id:m.id, thread:m.thread, request:m.secret_entry.request_id, until:job.until};
    showReceipt(row, m);
  }
  function updateReceipt(m) {
    const c = m.secret_entry;
    if (!latest || latest.id !== m.id || latest.request !== c?.request_id) return;
    const result = c.state === "sent" ? {
      acknowledged:"Message acknowledged", declined:"Delivery declined",
      unconfirmed:"No receipt confirmed", waiting:"Awaiting message receipt",
    }[c.receipt] || "Sent · Receipt unavailable" : {
      installed:"Received by " + c.recipient.node_name, entering:"In progress",
      expired:"Expired · No receipt confirmed", failed:"Failed", cancelled:"Cancelled",
      pending:c.submitted ? "Awaiting confirmation" : null,
    }[c.state];
    if (result) {
      if (latest.status.textContent !== result) latest.status.textContent = result;
      if (c.state !== "pending" && c.state !== "entering" && c.receipt !== "waiting")
        latest.until = null;
    }
  }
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

  function line(item, label) {
    item.clear?.();
    item.clear = null;
    item.box.onfocusout = null;
    visible.unobserve(item.box);
    item.box.className = "private-line";
    item.box.removeAttribute("aria-label");
    item.box.setAttribute("role", "status");
    item.box.replaceChildren(el("span", label));
  }
  function retire(item, label) {
    line(item, label);
    mounted.delete(item.box);
  }
  function progress(item, job) {
    const {box, m} = item;
    const node = m.secret_entry.collector.node_name;
    const labels = {
      sealing: "Encrypting…",
      sending: "Sending to " + node + "…",
      queued: "•••••••• · Waiting for " + node + " to confirm receipt",
      unsent: "Couldn’t encrypt. Nothing was sent.",
      uncertain: "Send unconfirmed. Check status before entering anything again.",
    };
    line(item, labels[job.phase]);
    if (job.phase === "unsent" || job.phase === "uncertain") {
      box.append(api.button(job.phase === "unsent" ? "Try again" : "Check status", async () => {
        if (pending.get(m.id) !== job || item.inbox !== scope()) return;
        pending.delete(m.id);
        // Review the original binding again. This never resubmits a value.
        await review(item);
        if (!item.clear && item.inbox === scope()) await refresh();
      }));
    }
  }
  function advance(job, phase) {
    if (pending.get(job.id) !== job || job.inbox !== scope()) return;
    job.phase = phase;
    if (latest?.id === job.id) {
      if (phase === "unsent") clearReceipt();
      else latest.status.textContent = {
        sealing:"Encrypting…", sending:"Sending…", queued:"Awaiting confirmation", uncertain:"Send unconfirmed",
      }[phase];
    }
    for (const item of mounted.values())
      if (item.inbox === job.inbox && item.m.id === job.id) progress(item, job);
  }
  // Review only cards that scroll into view. A restored row must have a
  // fresh binding before accepting input, even on a cached Inbox page.
  const visible = new IntersectionObserver(entries => {
    for (const entry of entries) {
      const item = mounted.get(entry.target);
      if (!item) continue;
      item.visible = entry.isIntersecting;
      if (item.visible && !item.attempts) void review(item);
    }
  });
  function sweep() {
    if (latest?.until && latest.until <= Date.now()) {
      latest.status.textContent = "Expired · No receipt confirmed";
      latest.until = null;
    }
    for (const [id, job] of pending)
      if (job.inbox !== scope() || job.until <= Date.now()) pending.delete(id);
    for (const item of mounted.values()) {
      if (!item.box.isConnected || item.inbox !== scope()) retire(item, "");
      else if (!live(item.m.secret_entry)) retire(item, "Expired · No receipt confirmed");
      else if (root.hidden || !api.focused()) item.clear?.();
      else if (item.visible && item.retryAt <= Date.now()) void review(item);
    }
  }
  setInterval(sweep, 500);

  function control(m, parent) {
    const card = m.secret_entry;
    if (card.state !== "pending" && card.state !== "unavailable") return;
    const box = el("div", null, "private-line");
    parent.append(box);
    const item = {m, box, inbox:scope()};
    if (card.state === "unavailable") return line(item, "Private entry unavailable");
    if (!live(card)) return line(item, "Expired · No receipt confirmed");
    if (card.submitted) return progress(item, {phase:"queued"});
    if (!window.gent?.sealEntry) return line(item, "Open Gent Desktop to enter privately.");
    mounted.set(box, item);
    const job = pending.get(m.id);
    if (job && job.inbox === item.inbox) return progress(item, job);
    prepare(item);
    visible.observe(box);
  }
  function prepare({box}) {
    box.className = "private-entry";
    box.setAttribute("role", "group");
    box.setAttribute("aria-label", "Gent Secrets");
    box.replaceChildren(el("span", "Checking private request…", "muted"));
  }

  const current = item => mounted.get(item.box) === item && item.box.isConnected &&
    scope() === item.inbox && canEnter(item.m);

  async function review(item) {
    if (!current(item) || item.reviewing || item.clear) return;
    const {m, box} = item, card = m.secret_entry;
    item.reviewing = true;
    item.retryAt = undefined;
    item.attempts = (item.attempts || 0) + 1;
    if (item.attempts === 1 || !box.classList.contains("private-entry")) prepare(item);
    const retry = box.querySelector("button");
    if (retry) retry.disabled = true;
    try {
      const { ready, binding, expires_at, prompt, waiting_for } = await send({ secret_review: { id:m.id } });
      if (!current(item)) return;
      if (waiting_for === "connection") {
        // A verified card can reach us through a replica before the
        // requesting node answers directly. No prompt or binding yet.
        const until = new Date(card.expires_at * 1000).toLocaleTimeString();
        const label = "Waiting for a secure connection to " + card.collector.node_name +
          ". Checking automatically until " + until + ".";
        if (box.textContent !== label) {
          const status = el("span", label, "muted");
          status.setAttribute("role", "status");
          box.replaceChildren(status);
        }
        item.retryAt = Date.now() + Math.min(12000, 3000 * 2 ** (item.attempts - 1));
        visible.observe(box);
        return;
      }
      if (!binding || expires_at !== card.expires_at || ready.request_id !== card.request_id ||
          ready.purpose !== card.purpose || !same(ready.collector, card.collector) ||
          !same(ready.recipient, card.recipient)) throw Error();
      // Inserting the controls grows a row without resizing the feed.
      // Keep a reader already at the latest message pinned to its field.
      const feed = box.closest(".feed");
      const atEnd = feed && feed.scrollHeight - feed.scrollTop - feed.clientHeight <= 2;
      render(item, ready, binding, prompt);
      visible.unobserve(box);
      item.attempts = 0;
      if (atEnd) feed.scrollTop = feed.scrollHeight;
    } catch {
      if (current(item)) {
        // Only repeat verification. Never re-seal, re-submit or
        // re-enable a field after an uncertain send without user action.
        item.retryAt = Date.now() + Math.min(30000, 3000 * 2 ** (item.attempts - 1));
        visible.observe(box);
        box.replaceChildren(el("span", "Couldn’t verify this request. Checking again automatically…", "muted"),
          api.button("Check again", () => review(item)));
        // A cached card may have expired, been answered elsewhere or
        // already been submitted. Fetch its latest signed status once.
        void refresh().catch(api.fail);
      }
    } finally {
      item.reviewing = false;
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
    summary.append("Send to ", el("bdi", endpoint(recipient)));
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
    const submit = el("button", "Send secret", "primary");
    submit.type = "button";
    submit.onclick = submitValue;
    // WebKit can move focus to a scrollable ancestor on mouse-down.
    // Keep the field focused until click, including on a cancelled press.
    // Keyboard focus, real blur and switching windows still clear input.
    submit.onmousedown = event => {
      if (event.button === 0 && document.activeElement === field) event.preventDefault();
    };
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
    box.onfocusout = event => {
      if (event.relatedTarget && !box.contains(event.relatedTarget)) clearField();
    };

    async function submitValue() {
      if (submit.disabled || !current(item) || root.hidden) return clearField();
      if (!api.focused()) {
        clearField();
        hint.textContent = "Nothing sent. Return to Gent and enter the value again.";
        return;
      }
      if (!valid(field.value)) return invalid();
      const job = {id:m.id, inbox, until:m.secret_entry.expires_at * 1000};
      pending.set(m.id, job);
      let timer;
      try {
        // No draft, ordinary reply, storage or automatic retry. Clear before
        // awaiting native sealing and submit only the sealed response.
        const sealed = window.gent.sealEntry(ready.public_key, field.value);
        advance(job, "sealing");
        submittedHere(m, job);
        const armor = await Promise.race([sealed, new Promise((_, reject) => {
          timer = setTimeout(reject, 10000);
        })]);
        clearTimeout(timer);
        if (pending.get(m.id) !== job || inbox !== scope() || !live(m.secret_entry)) return;
        if (!armor || typeof armor !== "string") throw Error();
        advance(job, "sending");
        const receipt = await send({secret_submit:{id:m.id, binding, armor}});
        advance(job, receipt?.submitted === true ? "queued" : "uncertain");
      } catch {
        advance(job, job.phase === "sending" ? "uncertain" : "unsent");
      } finally {
        clearTimeout(timer);
        // Leave the mounted view intact. The normal read reconciles this
        // card even when it moves from Needs input to Handled.
        if (inbox === scope() && job.phase !== "unsent") void refresh().catch(api.fail);
      }
    }
  }

  function removed(ids) {
    if (latest && ids.has(latest.id)) clearReceipt();
    retireControls(ids);
  }
  function retireControls(ids) {
    for (const id of ids) pending.delete(id);
    for (const item of mounted.values()) if (ids.has(item.m.id)) retire(item, "");
  }
  function reconcile(messages) {
    const finished = new Set(messages.filter(m => !m.secret_entry ||
      m.secret_entry.state !== "pending" || m.secret_entry.submitted).map(m => m.id));
    if (latest) {
      const m = messages.find(m => m.id === latest.id);
      if (m) updateReceipt(m);
    }
    retireControls(finished);
  }
  return { control, reconcile, removed, clear, clearReceipt, receipt: () => latest?.row,
    waitingThread: () => latest?.until && latest.thread,
  };
};
