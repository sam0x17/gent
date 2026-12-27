// Window-local work in progress. Only the daemon can issue message IDs and
// delivery receipts. An unconfirmed item never offers reply or delete actions.
window.gentOutbox = (api, { visible, refresh, edit }) => {
  const { el } = window.gentUI;
  const panel = el("div", null, "outgoing");
  panel.setAttribute("aria-live", "polite");
  const jobs = new Set();
  const tails = new Map();
  let upload;
  const checking = new Set();
  const answering = id => checking.has(id) || [...jobs].some(j => j.m.id === id && j.m.needs_input && !j.error);

  function paint() {
    const rows = [];
    for (const j of jobs) {
      if (!visible(j.m)) continue;
      const row = el("div", null, "outgoing-row");
      const target = j.m.to || (j.m.chat_tag ? "#" + j.m.chat_tag : j.m.name);
      const meta = el("div", null, "outgoing-meta");
      meta.append(el("strong", "You → " + target), el("span", j.state));
      const content = el("div", null, "outgoing-body");
      content.append(meta, el("div", j.preview, "outgoing-preview"));
      row.append(content);
      if (j.error) {
        row.classList.add("failed");
        content.append(el("div", j.error, "outgoing-error"));
        row.append(api.button("Retry", () => run(j)));
        if (j.mode !== "choice") row.append(api.button("Edit", () => {
          edit(j.m, j.draft);
          jobs.delete(j);
          paint();
        }));
        row.append(api.button("Dismiss", () => {
          jobs.delete(j);
          paint();
        }));
      }
      rows.push(row);
    }
    panel.replaceChildren(...rows);
    for (const box of document.querySelectorAll("[data-answer-for]")) {
      const busy = answering(box.dataset.answerFor);
      box.inert = busy;
      box.setAttribute("aria-busy", String(busy));
    }
  }

  function run(j) {
    if (!jobs.has(j)) return;
    j.error = null;
    // Preserve order per conversation. Gent has one chunk upload slot per
    // presenter, so only file jobs in unrelated conversations need to wait.
    const recipients = j.m.route?.recipients || [j.m.chat || j.m.id];
    const prior = [...new Set(recipients.map(id => tails.get(id)))].filter(Boolean);
    if (j.files && upload) prior.push(upload);
    j.state = prior.length ? "Waiting…" : j.files ? "Uploading…" : "Sending…";
    paint();
    const attempt = Promise.all(prior).then(async () => {
      if (!jobs.has(j)) return;
      const progress = state => {
        if (!jobs.has(j)) throw Error("Submission cancelled");
        if (state !== j.state) {
          j.state = state;
          paint();
        }
      };
      try {
        // An authoritative read can release the next message even if the
        // bridge loses this request's response.
        const observed = new Promise(resolve => { j.observed = resolve; });
        await Promise.race([j.deliver(progress), observed]);
      } catch (e) {
        if (!jobs.has(j)) return;
        j.error = e.message || String(e);
        j.state = "Send unconfirmed";
        if (!panel.isConnected || api.root.hidden || !visible(j.m))
          api.fail(Error("Send unconfirmed for " + (j.m.to || j.m.name) + ". Review it in Inbox → #all-messages."));
        paint();
        return;
      }
      if (!jobs.has(j)) return;
      progress("Accepted");
      // Do not hold the next send behind a read. A failed read never
      // converts an accepted message into a retryable send.
      refresh().finally(() => {
        if (jobs.delete(j)) paint();
      }).catch(api.fail);
    }).catch(api.fail);
    for (const id of recipients) tails.set(id, attempt);
    if (j.files) upload = attempt;
    attempt.then(() => {
      for (const id of recipients) if (tails.get(id) === attempt) tails.delete(id);
      if (upload === attempt) upload = null;
    });
  }

  return {
    panel, paint, answering,
    async checkQuestion(m, verify) {
      if (answering(m.id)) return false;
      checking.add(m.id);
      paint();
      try {
        return await verify();
      } finally {
        checking.delete(m.id);
        paint();
      }
    },
    enqueue(j) {
      jobs.add(j);
      run(j);
      panel.scrollTop = panel.scrollHeight;
    },
    reconcile(messages) {
      // A poll can see an accepted submission before its RPC returns.
      for (const j of jobs) {
        if (!j.draft.id || !messages.some(m => m.user && m.submission === j.draft.id)) continue;
        jobs.delete(j);
        j.observed?.();
      }
    },
    forget(ids) {
      for (const j of jobs) if (ids.has(j.m.id)) jobs.delete(j);
      paint();
    },
    clear() {
      jobs.clear();
      checking.clear();
      tails.clear();
      upload = null;
      panel.replaceChildren();
    },
  };
};
