// A verified native card is the only source of private controls. A chat
// message, a dashboard or a user-defined form cannot create one.
window.gentPrivateEntry = (api, showReceipt, link) => {
  const { el } = window.gentUI;
  const { icon } = window.gentIcons;
  const { send, root, scope, refresh } = api;
  // Only status lives across redraws. Never retain input or an envelope.
  const pending = new Map();
  const mounted = new Map();
  const viewers = new Map();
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
    const to = m.secret_entry.route ? "private stdin on " + m.secret_entry.route.node_name :
      recipient.chat_id === collector.chat_id ? source + " on " + recipient.node_name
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
      installed:c.route ? "Command completed on " + c.route.node_name : "Received by " + c.recipient.node_name, entering:"In progress",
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

  // Keep the private value outside the message tree, cache and selection
  // menus. A redraw can replace the card as soon as its envelope is sent.
  let dialog;
  const isViewer = card => ["show","shell_output"].includes(card?.route?.kind);
  function closeViewer() {
    dialog?.close();
    dialog = null;
  }
  function clear() {
    closeViewer();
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
    const node = m.secret_entry.route?.node_name || m.secret_entry.collector.node_name;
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
    if (dialog && !dialog.current()) closeViewer();
    for (const [box, card] of viewers) {
      if (!box.isConnected || !live(card)) {
        if (box.isConnected) box.replaceWith(el("span", "Private viewer expired", "muted"));
        viewers.delete(box);
      }
    }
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

  function privateField() {
    const field = el("input");
    field.readOnly = true;
    field.autocomplete = "off";
    field.spellcheck = false;
    field.type = "password";
    field.value = "••••••••";
    field.setAttribute("aria-label", "Masked secret");
    return field;
  }
  function viewerControls(row, reveal, copy) {
    const show = api.button("Reveal", reveal);
    const duplicate = api.button("", copy);
    show.prepend(icon("eye", 15));
    duplicate.append(icon("copy", 15));
    duplicate.title = "Copy secret to system clipboard";
    duplicate.setAttribute("aria-label", duplicate.title);
    row.append(show, duplicate);
    return [show, duplicate];
  }
  function viewerCard(m, parent) {
    const c = m.secret_entry;
    const box = el("div", null, "private-entry private-view");
    const heading = el("div", null, "private-heading");
    heading.append(icon("lock", 15), el("strong", "Private value"), el("span",
      "Until " + new Date(c.expires_at * 1000).toLocaleTimeString()));
    const row = el("div", null, "private-input");
    row.append(privateField());
    viewerControls(row, () => view(m, false), () => view(m, true));
    box.append(heading, el("bdi", c.route.node_name + (c.route.program ? " · " + c.route.program : "")), row,
      el("p", "Only open on a trusted screen. Other apps may read the clipboard.", "muted"));
    viewers.set(box, c);
    parent.append(box);
  }
  async function view(m, copy) {
    closeViewer();
    const c = m.secret_entry, inbox = scope();
    if (root.hidden || !api.focused() || !live(c)) return;
    const modal = el("dialog", null, "private-entry private-view");
    const field = privateField(), row = el("div", null, "private-input");
    const feedback = el("p", "Waiting for the sealed value…", "muted");
    feedback.setAttribute("role", "status");
    const done = api.button("Done", closeViewer);
    const title = el("div", null, "private-heading");
    title.append(icon("lock", 16), el("strong", c.purpose), done);
    row.append(field);
    const [reveal, duplicate] = viewerControls(row, () => open(false), () => open(true));
    let envelope, timer, revealed;
    modal.setAttribute("aria-label", "Gent Secrets private viewer");
    function mask() {
      clearTimeout(timer);
      if (revealed) {
        revealed.value = "";
        revealed.replaceWith(field);
        revealed = null;
      }
      reveal.replaceChildren(icon("eye", 15), "Reveal");
    }
    const active = { id:m.id,
      current: () => dialog === active && scope() === inbox && live(c) && api.focused() && !root.hidden,
      close: () => { mask(); envelope = null; modal.close(); modal.remove(); }
    };
    dialog = active;
    modal.oncancel = event => { event.preventDefault(); closeViewer(); };
    modal.append(title, el("bdi", c.route.node_name), row, feedback);
    document.body.append(modal);
    modal.showModal();
    async function value() {
      const key = await window.gent.privateViewerKey(m.id, c.expires_at);
      for (let attempt = 0; active.current() && !envelope && attempt < 90; attempt++) {
        const reply = await send({secret_view:{id:m.id, public_key:key}});
        if (!active.current()) throw Error();
        if (reply?.armor) envelope = reply.armor;
        else await new Promise(resolve => setTimeout(resolve, 650));
      }
      if (!envelope || !active.current()) throw Error();
      const text = await window.gent.openPrivateValue(m.id, envelope);
      if (!active.current() || !text) throw Error();
      return text;
    }
    async function open(toClipboard) {
      if (!active.current()) return;
      if (!toClipboard && revealed) { mask(); feedback.textContent = ""; return; }
      reveal.disabled = duplicate.disabled = true;
      try {
        if (toClipboard) {
          // Start the write during the click. WebKit requires user activation.
          if (window.ClipboardItem && navigator.clipboard?.write) {
            const bytes = value().then(text => new Blob([text], {type:"text/plain"}));
            await navigator.clipboard.write([new ClipboardItem({"text/plain":bytes})]);
          } else await window.gentCopyText(await value());
          feedback.textContent = "Copied to the system clipboard.";
        } else {
          const text = await value();
          if (!active.current()) return;
          revealed = el("textarea");
          revealed.readOnly = true;
          revealed.spellcheck = false;
          revealed.autocomplete = "off";
          revealed.setAttribute("aria-label", "Revealed secret");
          revealed.rows = Math.min(6, Math.max(2, text.split("\n").length));
          revealed.value = text;
          field.replaceWith(revealed);
          reveal.replaceChildren(icon("eye", 15), "Hide");
          feedback.textContent = "Hides in 15 seconds or when you leave the window.";
          timer = setTimeout(() => { mask(); feedback.textContent = ""; }, 15000);
        }
      } catch {
        mask();
        feedback.textContent = toClipboard ? "Couldn’t copy. Check access or use Reveal." :
          "Value unavailable. This request may have expired or opened on another Desktop.";
      } finally {
        reveal.disabled = duplicate.disabled = false;
      }
    }
    await open(copy);
  }
  function control(m, parent) {
    const card = m.secret_entry;
    if (isViewer(card) && live(card) && ["pending","installed"].includes(card.state)) {
      if (window.gent?.privateViewerKey && window.gent?.openPrivateValue) return viewerCard(m, parent);
      parent.append(el("p", "Open in an updated Gent Desktop to view privately.", "muted"));
      return;
    }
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
      const { ready, binding, expires_at, prompt, waiting_for, route } = await send({ secret_review: card.route ? { id:m.id, pipe:true } : { id:m.id } });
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
      if (route || card.route) {
        if (!route || route.kind !== "shell_input" || card.route?.kind !== route.kind ||
          route.node_id !== card.route.node_id || route.node_name !== card.route.node_name ||
          route.program !== card.route.program) throw Error();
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
    const pipe = m.secret_entry.route;
    summary.append("Send to ", el("bdi", pipe ? pipe.node_name + " · " + pipe.program : endpoint(recipient)));
    route.append(summary, el("div", "Requested by " + endpoint(collector)),
      el("div", collector.chat_id));
    if (direct) route.append(el("div", "Destination · " + recipient.chat_id));
    route.append(el("div", "Request · " + ready.request_id.slice(-12)));
    box.append(route, el("p", pipe ? "Only continue if you trust this command. Gent sends the value once to its private input." : "Only continue if you requested this. The destination OS user can read the private file.", "muted"));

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
    if (dialog && ids.has(dialog.id)) closeViewer();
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
