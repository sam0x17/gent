// Window-local sends. The timeline owns the local row until the daemon's
// message with the same submission ID replaces it. An RPC receipt alone is
// not a delivery receipt, and a successful refresh can be an unrelated view.
window.gentOutbox = (api, { container, visible, rowFor, edit }) => {
  const jobs = new Set(), tails = new Map(), checking = new Set();
  let upload;
  const answering = id => checking.has(id) ||
    [...jobs].some(j => j.m.id === id && j.m.needs_input && !j.error);

  function controls() {
    for (const box of document.querySelectorAll("[data-answer-for]")) {
      const busy = answering(box.dataset.answerFor);
      box.inert = busy;
      box.setAttribute("aria-busy", String(busy));
    }
  }
  function drop(j) {
    jobs.delete(j);
    j.row.remove();
    j.observed?.();
  }
  function failed(j, error) {
    j.error = error.message || String(error);
    j.status.textContent = "Send unconfirmed";
    j.row.classList.add("failed");
    const actions = api.group(api.button("Retry", () => run(j)));
    if (j.mode !== "choice") actions.append(api.button("Edit", () => {
      if (!jobs.has(j)) return;
      edit(j.m, j.draft);
      drop(j);
      controls();
    }));
    actions.append(api.button("Dismiss", () => {
      drop(j);
      controls();
    }));
    j.failure = api.el("div", null, "outgoing-error");
    j.failure.append(api.el("span", j.error), actions);
    j.body.append(j.failure);
    controls();
    if (!j.row.isConnected || api.root.hidden)
      api.fail(Error("Send unconfirmed for " + (j.m.to || j.m.name) + ". Review it in Inbox."));
  }

  function run(j) {
    if (!jobs.has(j)) return;
    j.error = null;
    j.failure?.remove();
    j.row.classList.remove("failed");
    // Preserve order per recipient, including shared rooms. Gent has one
    // chunk upload slot, but an unrelated text send never waits on it.
    const recipients = j.m.route?.recipients || [j.m.chat || j.m.id];
    const prior = [...new Set(recipients.map(id => tails.get(id)))].filter(Boolean);
    if (j.files && upload) prior.push(upload);
    j.status.textContent = prior.length ? "Waiting…" : j.files ? "Uploading…" : "Sending…";
    controls();
    const attempt = Promise.all(prior).then(async () => {
      if (!jobs.has(j)) return;
      const progress = state => {
        if (!jobs.has(j)) throw Error("Submission cancelled");
        if (state !== j.status.textContent) j.status.textContent = state;
      };
      try {
        // A matching poll can release the next send before the bridge returns.
        const observed = new Promise(resolve => { j.observed = resolve; });
        const receipt = await Promise.race([j.deliver(progress), observed]);
        if (!jobs.has(j)) return;
        j.ids = Object.values(receipt?.messages || {});
        if (receipt?.message_id) j.ids.push(receipt.message_id);
      } catch (e) {
        if (jobs.has(j)) failed(j, e);
        return;
      }
      j.status.textContent = "Accepted · Updating…";
      j.accepted = Date.now();
      // Release file references and retry capability immediately. Refresh
      // in the background without blocking the next message or navigation.
      j.submission = j.draft.id;
      j.draft = j.deliver = null;
      trimCache();
      void api.refresh().catch(api.fail);
    }).catch(api.fail);
    for (const id of recipients) tails.set(id, attempt);
    if (j.files) upload = attempt;
    attempt.then(() => {
      for (const id of recipients) if (tails.get(id) === attempt) tails.delete(id);
      if (upload === attempt) upload = null;
    });
  }
  function rows() {
    return [...jobs].filter(j => j.inView || visible(j.m, j.error)).map(j => j.row);
  }
  function matches(j, message) {
    if (!message.user || !message.submission || message.submission !== (j.submission || j.draft?.id)) return false;
    const m = j.m;
    if (!m.route) return message.reply_to === m.id && message.thread === m.thread && message.chat === m.chat;
    return !message.reply_to && (m.route.recipients || [m.chat]).includes(message.chat);
  }
  function trimCache() {
    // Keep the same budget as a cached page for accepted, offscreen rows.
    // Never discard unconfirmed work, retry controls or a visible message.
    const hidden = [...jobs].filter(j => j.accepted && !j.row.isConnected);
    for (const j of hidden.slice(0, -128)) drop(j);
  }
  return {
    rows, controls, answering,
    leaveView() {
      for (const j of jobs) j.inView = false;
    },
    inView: () => [...jobs].filter(j => j.inView),
    matches,
    needsRefresh() {
      const now = Date.now();
      // Slow down if the submission is outside the latest page.
      const due = [...jobs].filter(j => j.accepted && j.row.isConnected && !(j.nextRead > now));
      for (const j of due) j.nextRead = now + (now - j.accepted < 30000 ? 2000 : 30000);
      return due.length > 0;
    },
    hasThread: thread => [...jobs].some(j => j.m.thread === thread),
    async checkQuestion(m, verify) {
      if (answering(m.id)) return false;
      checking.add(m.id);
      controls();
      try {
        return await verify();
      } finally {
        checking.delete(m.id);
        controls();
      }
    },
    enqueue(j) {
      const target = j.m.to || (j.m.chat_tag ? "#" + j.m.chat_tag : j.m.name);
      const {row, body, heading} = rowFor(j);
      row.classList.add("outgoing-row");
      row.dataset.own = "true";
      // Local IDs are for scroll anchoring only. No message actions or
      // read receipts are bound to an unconfirmed row.
      row.dataset.id = "local-" + api.uuid();
      const status = api.el("span", "", "outgoing-status");
      status.setAttribute("role", "status");
      heading.append(api.el("small", "to " + target), status);
      Object.assign(j, {row, body, status});
      jobs.add(j);
      const feed = container();
      if (feed && (j.inView || visible(j.m))) {
        feed.querySelector(".feed-empty")?.remove();
        feed.append(row);
        feed.scrollTop = feed.scrollHeight;
      }
      run(j);
    },
    reconcile(messages, background = false) {
      if (!jobs.size) return;
      for (const j of jobs) {
        if (background && (j.inView || j.row.isConnected)) continue;
        if (messages.some(m => matches(j, m))) drop(j);
      }
      controls();
    },
    forget(ids) {
      for (const j of jobs)
        if (ids.has(j.m.id) || j.ids?.some(id => ids.has(id))) drop(j);
      controls();
    },
    clear() {
      for (const j of jobs) drop(j);
      checking.clear();
      tails.clear();
      upload = null;
    },
  };
};
