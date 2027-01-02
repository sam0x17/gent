// Desktop presentation for the shared Inbox client. Drafts, submissions,
// file validation, alert delivery and routing settings live in inbox.js.
window.gentActivity = (api) => {
  const { el, byId } = window.gentUI;
  const { icon, tool, avatar, badge } = window.gentIcons;
  const { root, call, button, fail, reload } = api;
  const center = () => window.gentCenter;
  const { format, link, plainText } = window.gentMessageFormat(api, byTag);
  const secrets = window.gentPrivateEntry(api, showPrivateReceipt, link);
  const bindMessage = window.gentMessageActions(api, {
    scope: () => settings?.inbox || overview?.inbox,
    mark,
    removeMessages,
  });
  const outbox = window.gentOutbox(api, {
    container: () => !api.editor() && !root.hidden && feed,
    visible(m, error) {
      if (query.pending && !query.search) return page?.messages.some(p => p.id === m.id);
      if (!query.search && !query.pending) {
        if (query.chat) return m.chat === query.chat;
        if (!query.tag) return true;
        if (m.route) return room()?.id === m.id;
        if (m.tags.includes(query.tag) || page?.messages.some(p => p.thread === m.thread)) return true;
      }
      return !!error && page?.messages.some(p => p.id === m.id);
    },
    rowFor(j) {
      const row = el("article", null, "post");
      const body = el("div", null, "post-content");
      const heading = el("div", null, "post-head");
      heading.append(window.gentOwner.label(), api.when({ at: Date.now() / 1000 }));
      if (!j.m.route) body.append(reference(j.m, j.m.chat));
      const text = el("div", null, "post-text rich-text");
      text.append(format({text:j.preview}));
      body.append(heading, text);
      for (const file of j.attachments) body.append(attachment(file));
      row.append(avatar(j.m.chat, true), body);
      return {row, body, heading};
    },
    edit(m, draft) {
      if (m.route ? room()?.id !== m.id : !page?.messages.some(row => row.id === m.id))
        throw Error("Open the original conversation to edit this message.");
      api.restoreDraft(m.id, draft);
      selected = m.route ? "" : m.id;
      editing = false;
      redraw();
      input.focus();
    },
  });
  const rooms = window.gentRooms(api, { postTools, attachment, byTag, bindMessage, format });
  const room = () => rooms.describe(settings, query, agents, center().chat());
  const search = byId("activity-search");
  const input = el("textarea"),
    compose = el("div", null, "compose-area");
  const feed = el("div", null, "feed");
  const chatHeader = el("div", null, "chat-heading");
  const pageTitle = el("h1", "Inbox", "sr-only");
  feed.setAttribute("role", "feed");
  feed.setAttribute("aria-label", "Inbox messages");
  // A resize (including opening the side panel) may reflow the whole feed.
  // Follow it only when the reader was already at the latest message.
  let anchored = true,
    lastWidth,
    lastHeight;
  feed.addEventListener("scroll", () => {
    if (feed.clientWidth === lastWidth && feed.clientHeight === lastHeight)
      anchored = feed.scrollHeight - feed.scrollTop - feed.clientHeight <= 2;
  });
  new ResizeObserver(() => {
    lastWidth = feed.clientWidth;
    lastHeight = feed.clientHeight;
    if (anchored && feed.clientHeight) feed.scrollTop = feed.scrollHeight;
  }).observe(feed);
  let settings,
    agents = [],
    query = {},
    depth = 1,
    queryTimer;
  let selected,
    page,
    jump = true,
    editing = false;
  let overview,
    quickRows = [],
    quickFilter = "",
    quickError,
    lastRevision,
    generation = 0;

  // Bounded, window-only cache. Never persist a message, answer or file.
  // The unfiltered page also supplies a first look at a never-opened filter.
  const pages = new Map();
  const key = () => JSON.stringify([query, depth, !!center().chat()]);
  // Fetching older pages expands this view. Keep its rows mounted while
  // loading instead of replacing them with a preview of the first page.
  const viewKey = () => JSON.stringify([query, !!center().chat()]);
  const all = JSON.stringify([{}, 1, false]);
  const questions = JSON.stringify([{pending:true}, 1, false]);
  let savedScroll, renderedKey, revealAfterLoad;

  // Retain replies for this visit, even when their question moves to
  // Handled or a search excludes the new text.
  const sentHere = new Map();
  function leaveView() {
    outbox.leaveView();
    sentHere.clear();
    secrets.clearReceipt();
  }
  function showPrivateReceipt(row, m) {
    api.clearAlerts(new Set([m.id]));
    if (root.hidden || api.editor()) return;
    feed.append(row);
    anchored = true;
    feed.scrollTop = feed.scrollHeight;
  }
  function sentPage() {
    const privateThread = secrets.waitingThread();
    // The unfiltered question history already includes the send and its
    // receipt. Only private entry may still need a separate lookup.
    if (query.pending && !query.search && settings?.question_replies && !privateThread) return;
    const jobs = outbox.inView();
    const waiting = [...sentHere.values()].filter(m => ["pending","at_node"].includes(m.delivery));
    // A request can move off the first Handled page.
    // Refresh its receipt independently of the displayed page.
    if (!jobs.length && !waiting.length && !privateThread) return;
    const threads = new Set([...jobs.map(j => j.m.thread), ...waiting.map(m => m.thread)]);
    if (privateThread) threads.add(privateThread);
    const thread = threads.size === 1 && [...threads][0];
    return (thread ? call("list", {thread}) : call("activity")).catch(() => null);
  }
  function updateSent(sent) {
    if (!sent) return false;
    const jobs = outbox.inView();
    if (!jobs.length && !sentHere.size) return false;
    let changed = false;
    for (const m of sent.messages) {
      if (!sentHere.has(m.id) && !jobs.some(j => outbox.matches(j, m))) continue;
      if (JSON.stringify(sentHere.get(m.id)) === JSON.stringify(m)) continue;
      sentHere.set(m.id, m);
      changed = true;
    }
    while (sentHere.size > 64) sentHere.delete(sentHere.keys().next().value);
    return changed;
  }
  function remember(id, data) {
    // The first Needs input snapshot combines three 64-row pages.
    if (data.messages.length > (id === questions ? 192 : 128)) return;
    pages.delete(id);
    pages.set(id, data);
    if (pages.size > 16) {
      // The sidebar counts stay on screen while visiting individual rooms.
      for (const key of pages.keys()) {
        if (key === all || key === questions) continue;
        pages.delete(key);
        break;
      }
    }
  }
  // A first visit can start from the cached all-messages page. Only include
  // branches whose question is actually in that page.
  function questionPreview(messages) {
    const ids = new Map(messages.map(m => [m.id, m]));
    const rows = [];
    for (const m of messages) {
      let parent = m;
      const seen = new Set();
      while (parent && parent.chat === m.chat && parent.thread === m.thread && !seen.has(parent.id)) {
        if (parent.handled != null || parent.question || parent.secret_entry) {
          rows.push(parent === m ? m : {...m, question_id:parent.id});
          break;
        }
        seen.add(parent.id);
        parent = ids.get(parent.reply_to);
      }
    }
    return rows;
  }
  // Open questions have their own cursor. The newest page of ordinary
  // activity can be entirely replies or chatter, even with a red badge.
  // Keep history and drafts mounted while the full timeline catches up.
  function withLatest(base, fresh) {
    const rows = new Map(base.messages.map(m => [m.id, m]));
    for (const m of fresh.messages) rows.set(m.id, m);
    return {...base, messages:[...rows.values()]};
  }
  const needsInput = () => query.pending && !query.search && !query.chat && !query.tag;
  function preview(config) {
    const id = key();
    const exact = needsInput() ? pages.get(questions) : pages.get(id);
    const pool = pages.get(all);
    const tagged = query.tag && new Set(pool?.messages.filter(m => m.tags.includes(query.tag)).map(m => m.thread));
    const matches = (m) =>
      (!query.chat || m.chat === query.chat) &&
      (!tagged || tagged.has(m.thread));
    const partial = !exact && pool && !query.search &&
      (query.pending ? questionPreview(pool.messages) : pool.messages).filter(matches);
    const next = exact || (partial?.length && { messages: partial, next: null });
    if (renderedKey === viewKey() && page && root.classList.contains("activity")) {
      if (jump) {
        // Returning from another Desktop tab reuses the mounted feed.
        // Preserve older rows, including the current reply target.
        if (exact && (needsInput() || id === all)) render(config, withLatest(sourcePage, exact), true);
        feed.scrollTop = feed.scrollHeight;
        anchored = true;
      }
      return;
    }
    if (config && next) {
      render(config, next, true);
    } else {
      page = null;
      compose.replaceChildren();
      feed.replaceChildren(el("p", "Loading messages…", "feed-empty muted"));
      root.classList.add("activity");
      chatHeading(center().chat());
      feed.append(...outbox.rows());
      root.replaceChildren(pageTitle, chatHeader, api.error, feed, removal, compose);
      center().drawSide();
      center().layout();
    }
  }
  function invalidate() {
    generation++;
    pages.clear();
    lastRevision = renderedKey = undefined;
  }
  // Keep the authoritative page for rollback. Filter pending removals from
  // every render, including cached navigation and older in-flight reads.
  const removing = new Set();
  const removal = el("div", null, "ib-saving");
  removal.setAttribute("role", "status");
  let sourcePage, mutationVersion = 0;
  const reading = new Map();
  // Keep the persisted copies intact until the daemon commits. Every view,
  // including stale reads and cached navigation, sees the latest click.
  function projected(m) {
    const job = reading.get("handled" + m.id);
    if (!job) return m;
    return {...m, handled:job.desired, needs_input:!job.desired};
  }
  function handling() {
    return [...reading.values()].filter(job => job.flag === "handled");
  }
  function filtered(source) {
    if (!source || (!removing.size && !handling().length)) return source;
    return { ...source, messages: source.messages.filter(m => !removing.has(m.id)).map(projected) };
  }
  function repaintMessages() {
    removal.textContent = removing.size ? "Deleting…" : "";
    if (!root.hidden && !api.editor() && sourcePage && page)
      render(settings, sourcePage, true);
    else center().paintDock();
  }
  async function removeMessages(inbox, ids) {
    if (ids.some(id => removing.has(id))) return;
    const target = ids.includes(selected) ? current() : null;
    const view = viewKey();
    if (target) {
      selected = "";
      editing = false;
    }
    for (const id of ids) removing.add(id);
    repaintMessages();
    try {
      await call("delete_messages", { inbox, message_ids: ids });
    } catch (error) {
      if (api.scope() !== inbox) return;
      for (const id of ids) removing.delete(id);
      if (target && viewKey() === view && !selected && !api.editor() && !root.hidden && !input.isConnected)
        selected = target.id;
      repaintMessages();
      void api.refresh();
      throw error;
    }
    if (api.scope() !== inbox) return;
    api.forgetMessages(new Set(ids));
    void api.refresh();
  }
  function forgetMessages(ids) {
    secrets.removed(ids);
    mutationVersion++;
    generation++;
    lastRevision = undefined;
    for (const id of ids) {
      removing.delete(id);
      reading.delete("handled" + id);
    }
    removal.textContent = removing.size ? "Deleting…" : "";
    outbox.forget(ids);
    for (const id of ids) sentHere.delete(id);
    // A cached preview must never outlive deletion of its original.
    function keep(m) {
      if (ids.has(m.reply_to)) m.parent = null;
      return !ids.has(m.id);
    }
    quickRows = quickRows.filter(keep);
    for (const m of sentHere.values()) keep(m);
    for (const source of new Set([page, sourcePage, ...pages.values()]))
      if (source) source.messages = source.messages.filter(keep);
    repaintMessages();
  }
  function clearCache() {
    pages.clear();
    settings = null;
    outbox.clear();
    removing.clear();
    reading.clear();
    reader.idle();
    removal.textContent = "";
    agents = [];
    quickRows = [];
    overview = null;
    lastRevision = undefined;
    generation++;
    reset();
  }
  function reset() {
    leaveView();
    reader.reset();
    secrets.clear();
    savedScroll = renderedKey = revealAfterLoad = undefined;
    clearTimeout(queryTimer);
    search.value = "";
    query = {};
    depth = 1;
    editing = false;
    sourcePage = page = selected = null;
    jump = true;
    composition = undefined;
    rooms.clear();
    feed.replaceChildren();
    compose.replaceChildren();
  }
  function channel(next) {
    if (api.tags.isAll(next.tag)) next = {};
    if (
      query.chat !== next.chat ||
      query.tag !== next.tag ||
      query.pending !== next.pending ||
      query.search ||
      !root.classList.contains("activity")
    )
      window.gentHistory?.record();
    reset();
    query = next;
    center().overlayOff();
    return reload();
  }
  function applySearch() {
    leaveView();
    query.search = search.value.trim();
    depth = 1;
    jump = true;
    selected = revealAfterLoad = null;
    editing = false;
    return reload();
  }
  search.oninput = () => {
    clearTimeout(queryTimer);
    queryTimer = setTimeout(applySearch, 220);
  };
  function target(m) {
    reset();
    revealAfterLoad = m;
    center().overlayOff();
  }
  function current() {
    return selected && page?.messages.find(m => m.id === selected);
  }
  function needsForm(m) {
    return m.needs_input && !m.resolution && m.fields.length && !standalone(m);
  }
  function standalone(m) {
    return m.needs_input && !m.resolution && m.fields.length === 1 && ["yes_no", "single"].includes(m.fields[0].kind);
  }
  function navigation(side, totals) {
    const editor = api.editor();
    const filter = (name, key, value, n, glyph, who, tone) => {
      const create = () => button("", () => channel(key ? { [key]: value } : {}), "side-option");
      const tag = key === "tag" || key === "chat";
      const b = tag
        ? window.gentMenu.trigger(JSON.stringify([settings.inbox, key, value, name, settings.tag_versions?.[name]]), create)
        : create();
      b.setAttribute(
        "aria-current",
        String(
          !editor &&
            (key ? query[key] === value : !query.pending && !query.tag && !query.chat),
        ),
      );
      if (!key) b.setAttribute("aria-label", "#all-messages");
      if (key === "pending") b.dataset.pending = "";
      b.title = who ? [name, who.node, who.id].join(" · ") : name;
      if (tag) b.dataset.color = tone || "blue";
      if (tag) bindTag(b, name, who?.id);
      b.append(icon(glyph), el("span", name), badge(n));
      side.append(b);
    };
    filter("Needs input", "pending", true, totals.pending, "circle-help");
    filter("all-messages", null, null, totals.unread, "hash");
    const manage = button("Tags", () => api.configure(null, true), "side-option");
    manage.prepend(icon("tag"));
    manage.setAttribute("aria-current", String(editor === "Tags"));
    manage.title = "Edit shared tags";
    side.append(manage);
    for (const [name, tag] of Object.entries(settings?.tags || {}))
      filter(name, "tag", name, totals.tags?.[name], "hash", null, tag.color || "blue");
    side.append(el("h4", "Chat tags"));
    for (const a of agents) {
      const tag = settings?.chats[a.id]?.chat_tag;
      filter(tag?.name || a.name, "chat", a.id, totals.chats?.[a.id], "hash", a, tag?.color);
    }
    if (editor) center().title(editor, editor === "Tags" ? "tag" : "settings");
    else if (query.pending) center().title("Needs input", "circle-help");
    else center().title(
      settings?.chats[query.chat]?.chat_tag?.name ||
        agents.find((a) => a.id === query.chat)?.name ||
        query.tag || "all-messages",
      "hash",
    );
  }
  function redraw() {
    for (const row of feed.querySelectorAll("article"))
      row.dataset.active = String(row.dataset.id === selected);
    composeReply();
    center().paintDock();
  }
  // Each click changes the control immediately. Serialize writes for one
  // message while allowing navigation and other messages to proceed.
  function readControl(m) {
    return api.messageFlags(m, value => {
      api.error.textContent = "";
      return mark(m, value, "handled").catch(fail);
    }, reading);
  }
  function paintFlags(id, flag, value, saving) {
    for (const container of [rooms.rowFor(id), byId("dock")]) {
      if (!container) continue;
      for (const node of container.querySelectorAll("[data-flag]"))
        if (node.dataset.message === id && node.dataset.flag === flag) api.paintFlag(node, value, saving);
    }
  }
  function triage(id) {
    if (overview) {
      let pending = overview.pending;
      for (const job of handling()) pending += Number(job.saved) - Number(job.desired);
      center().pending(Math.max(0, pending));
    } else center().paintDock();
    if (root.hidden || api.editor() || !page || !rooms.rowFor(id)?.isConnected) return;
    const focused = document.activeElement === rooms.rowFor(id).querySelector(".completion");
    render(settings, sourcePage, page !== livePage, id);
    if (focused) rooms.rowFor(id)?.querySelector(".completion")?.focus({preventScroll:true});
  }
  // The streams are independent. Advance only across this exact write.
  // A gap means another change needs to be fetched by the normal poll.
  const markerCursor = {handled:"handling_revision", reaction:"reaction_revision", read:"revision"};
  function advance(change, flag, live) {
    if (!change || change.inbox !== api.scope()) return false;
    const cursor = markerCursor[flag];
    for (const state of new Set([settings, api.config()])) {
      if (state?.inbox === change.inbox && state[cursor] === change.before) state[cursor] = change.after;
    }
    // Read receipts affect per-tag totals. Let the next change hint fetch
    // those totals without reloading the history underneath the reader.
    if (flag !== "read" && lastRevision?.[cursor] === change.before &&
        (flag !== "handled" || (live && !quickFilter && overview?.handling_revision === change.before))) {
      lastRevision[cursor] = change.after;
    }
    return api.config()?.[cursor] === change.after;
  }
  function rememberFlag(m, flag, value) {
    // Keep the projected row intact when an earlier save finishes during
    // an undo. Other controls can update in place without a new render.
    if (flag !== "handled") {
      m[flag] = value;
      rooms.savedFlag(m.id, flag, value);
      const visible = page?.messages.find(row => row.id === m.id);
      if (visible) visible[flag] = value;
    }
    const copies = new Set([quickRows, sourcePage?.messages]);
    for (const cached of pages.values()) copies.add(cached.messages);
    for (const rows of copies) {
      const copy = rows?.find(row => row.id === m.id);
      if (!copy) continue;
      copy[flag] = value;
      if (flag === "handled") copy.needs_input = !value;
    }
    if (value && flag !== "reaction") api.clearAlerts(new Set([m.id]));
    mutationVersion++;
    generation++;
  }
  async function saveHandling(id, job) {
    const delays = [120, 360, 900, 1800];
    while (reading.get("handled" + id) === job && job.desired !== job.saved) {
      const value = job.desired;
      try {
        const result = await call("handle", {message_id:id, handled:value});
        return {value, result};
      } catch (error) {
        // Only a definite refusal before dispatch is safe to retry. A
        // timeout could have committed and a peer may have since edited it.
        if (!delays.length || !["Inbox busy. Try again.", "daemon is busy; retry the same request"].includes(error.message))
          throw error;
        await new Promise(resolve => setTimeout(resolve, delays.shift()));
      }
    }
  }
  async function mark(m, desired = !m.read, flag = "read", receipt) {
    if (m.user) return;
    if (flag === "read") {
      if (desired) reader.release(m.id);
      else reader.hold(m.id);
    }
    const inbox = api.scope();
    const key = flag + m.id;
    const active = reading.get(key);
    if (active) {
      active.desired = desired;
      if (flag === "handled") triage(m.id);
      else paintFlags(m.id, flag, desired, true);
      return;
    }
    const live = page === livePage && settings?.handling_revision === overview?.handling_revision;
    const job = { flag, desired, saved:flag === "reaction" ? m.reaction ?? null : !!m[flag] };
    reading.set(key, job);
    let refresh = false;
    try {
      if (flag !== "handled") paintFlags(m.id, flag, desired, true);
      while (job.saved !== job.desired) {
        let value = job.desired, result;
        if (receipt) {
          result = await receipt;
          receipt = null;
        } else if (flag === "handled") {
          // Dispatch before laying out even a very long question history.
          const request = saveHandling(m.id, job);
          generation++;
          triage(m.id);
          const response = await request;
          if (!response) break;
          ({value, result} = response);
        } else if (flag === "reaction") result = await call("react", {inbox, message_id:m.id, reaction:value});
        else result = await call(value ? "read" : "unread", {message_id:m.id});
        if (reading.get(key) !== job || api.scope() !== inbox) return;
        const change = result?.change;
        if (change && change.inbox === inbox && api.config()?.[markerCursor[flag]] > change.after) {
          // A newer peer edit was already loaded while the receipt was in
          // flight. Never copy this older value over that page.
          refresh = true;
          const current = sourcePage?.messages.find(row => row.id === m.id);
          if (current) job.saved = current[flag];
          if (job.desired !== value) continue;
          break;
        }
        if (!advance(change, flag, live)) refresh = true;
        if (flag === "handled" && overview) {
          overview.pending = Math.max(0, overview.pending + Number(job.saved) - Number(value));
          if (change && overview.handling_revision === change.before)
            overview.handling_revision = change.after;
        }
        job.saved = value;
        rememberFlag(m, flag, value);
      }
    } catch (error) {
      if (reading.get(key) !== job) return;
      refresh = true;
      throw error;
    } finally {
      if (reading.get(key) === job) {
        reading.delete(key);
        if (flag === "handled" && job.desired !== job.saved) triage(m.id);
        paintFlags(m.id, flag, job.saved, false);
        if (refresh) {
          lastRevision = undefined;
          void api.refresh();
        }
      }
    }
  }
  let livePage, seenTimer;
  // Read receipts change dots and counts, never membership of a view.
  const inRoom = () => !query.search &&
    !root.hidden && !api.editor() && api.focused();
  function visiblePosts(hover) {
    if (!inRoom() || !page || page !== livePage || renderedKey !== viewKey() ||
        settings?.inbox !== api.scope()) return new Set();
    return api.visibleBodies(feed, ".post .post-text", hover);
  }
  const reader = api.trackReading(hover => {
    const visible = visiblePosts(hover);
    const caughtUp = (query.chat || query.tag) && api.atEnd(feed, visible);
    return page?.messages.filter(m =>
      (caughtUp || visible.has(m.id)) && !reading.has("read" + m.id)) || [];
  }, rows => {
    const receipt = api.saveReads(rows);
    Promise.all(rows.map(m => mark(m, true, "read", receipt))).catch(fail);
  });
  function checkVisible() {
    reader.check();
    clearTimeout(seenTimer);
    if (!inRoom()) return;
    seenTimer = setTimeout(() => {
      const visible = visiblePosts();
      if (!visible.size) return;
      const updates = page.messages.filter(m => visible.has(m.id) &&
        !m.user && !m.needs_input && !m.question && !m.secret_entry);
      if (updates.length) api.clearAlerts(new Set(updates.map(m => m.id)));
    }, 300);
  }
  feed.addEventListener("scroll", checkVisible, {passive:true});
  window.addEventListener("focus", checkVisible);
  document.addEventListener("visibilitychange", checkVisible);
  document.addEventListener("close", checkVisible, true);
  new ResizeObserver(checkVisible).observe(feed);
  function select(m, tags = false) {
    editing = tags;
    selected = m.id;
    redraw();
    center().overlayOff();
    if (!tags && !needsForm(m)) input.focus({ preventScroll: true });
  }
  function cancelReply() {
    selected = "";
    editing = false;
    redraw();
    if (input.isConnected) input.focus({ preventScroll:true });
  }
  compose.addEventListener("keydown", event => {
    if (event.key !== "Escape" || event.isComposing || event.defaultPrevented || !selected) return;
    event.preventDefault();
    cancelReply();
  });
  function choices(m, node) {
    if (m.secret_entry) return secrets.control(m, node);
    if (!standalone(m)) return;
    const choices = api.group();
    choices.classList.add("inline-choices");
    if (m.fields[0].label !== m.text) choices.append(el("strong", m.fields[0].label));
    api.quick(m, choices, (v) => api.submit(m, "choice", v));
    node.append(choices);
  }
  function attachment(file) {
    const line = el("div", null, "attachment file-chip");
    line.append(icon("paperclip", 15), el("strong", file.name),
      el("span", file.byte_length.toLocaleString() + " bytes"));
    line.title = "Delivery confirms the message only. File download is unconfirmed.";
    return line;
  }
  function boardLink(foot, m) {
    const board = center().board(m.chat);
    const old = foot.querySelector(".board-link");
    if (old && old.textContent === board?.board.title) return;
    old?.remove();
    if (!board) return;
    const b = button(board.board.title, () => center().openBoard(m.chat), "board-link");
    b.prepend(icon("chart-no-axes-combined", 14));
    foot.prepend(b);
  }
  function boardLinks() {
    if (!page) return;
    const messages = new Map(page.messages.map((m) => [m.id, m]));
    for (const foot of feed.querySelectorAll(".post-tools")) {
      const m = messages.get(foot.closest("[data-id]").dataset.id);
      if (m) boardLink(foot, m);
    }
  }
  function chatHeading(chat) {
    chatHeader.hidden = !chat;
    chatHeader.replaceChildren();
    if (chat) {
      const label = el("div");
      label.append(
        el("h1", chat.name),
        el("span", [chat.provider, chat.node].filter(Boolean).join(" · "), "muted"),
      );
      chatHeader.append(avatar(chat.id), label);
    }
  }
  function byTag(name, chat) {
    if (center().chat() || root.hidden) center().navigate("inbox");
    return channel(chat ? { chat } : { tag: name });
  }
  function bindTag(node, name, chat, edit, unassign) {
    window.gentMenu.bind(node, () => {
      const items = [{ title: "Show messages", run: () => byTag(name, chat).catch(fail) }];
      if (chat || Object.hasOwn(settings?.tags || {}, name)) {
        items.push({
          title: chat ? "Chat settings…" : "Edit tag…",
          run: edit || (() => api.configure(chat, !chat, name)),
        });
        const remove = unassign || api.tags.deletion(name, chat);
        if (remove) items.push(remove);
      }
      return items;
    });
  }
  function reference(parent, chat) {
    if (!parent) return el("div", "Original message unavailable", "quote unavailable");
    const quote = button("", () => jumpTo(parent), "quote");
    const author = parent.user ? window.gentOwner.label() : el("strong", parent.name);
    const summary = api.excerpt(parent, 120) || "Message";
    quote.append(avatar(chat, parent.user), author, el("span", summary));
    quote.setAttribute("aria-label", "Jump to message from " + (parent.user ? "you" : parent.name) + " · " + summary);
    return quote;
  }
  function article(m, parent) {
    const row = el("article", null, "post");
    row.setAttribute("aria-label", m.user ? "You" : m.name);
    row.dataset.id = m.id;
    row.dataset.active = String(m.id === selected);
    const content = el("div", null, "post-content");
    const heading = el("div", null, "post-head");
    heading.append(m.user ? window.gentOwner.label() : el("strong", m.name), api.when(m));
    if (m.user && !m.reply_to) heading.append(el("small", m.chat_tag ? "to" : "to " + m.name));
    heading.append(...api.tags.badges(m, byTag));
    const status = api.status(m) || (m.handled ? "Handled" : "");
    if (!m.secret_entry && status) heading.append(el("small", status, m.needs_input ? "attention" : ""));
    if (!m.user) heading.append(readControl(m));
    if (m.reply_to) content.append(reference(parent, m.chat));
    const text = el("div", null, "post-text rich-text");
    text.tabIndex = 0;
    text.dataset.messageText = m.id;
    text.append(format(m));
    content.append(heading, text);
    for (const f of m.attachments) content.append(attachment(f));
    choices(m, content);
    content.append(postTools(m, row, text));
    row.append(avatar(m.chat, m.user), content);
    return row;
  }
  function postTools(m, row, target = row) {
    if (target === row) row.tabIndex = 0;
    const foot = el("div", null, "post-tools");
    if (!m.user) foot.append(api.reactions(m,
      value => mark(m, value, "reaction").catch(fail), reading.get("reaction" + m.id)));
    boardLink(foot, m);
    const edit = button("Tags", () => select(m, true));
    edit.prepend(icon("tag", 13));
    const label = needsForm(m) ? "Answer" : "Reply";
    const reply = button(label, () => select(m));
    reply.prepend(icon("reply", 14));
    foot.append(edit);
    if (!m.secret_entry) foot.append(reply);
    const context = () => jumpTo(m, true);
    if (query.search || query.pending) foot.append(button("Show in timeline", context));
    bindMessage(row, [m], () => [
      ...(m.secret_entry ? [] : [{ title: label, run: () => reply.click() }]),
      ...(query.search || query.pending ? [{ title: "Show in timeline", run: context }] : []),
      { title: "Edit message tags…", run: () => edit.click() },
    ], target);
    return foot;
  }
  let composition;
  function replyStrip(m) {
    const strip = api.replyContext(m, () => {
      if (selected !== m.id || !strip.isConnected) return;
      const details = rooms.rowFor(m.id)?.querySelector(".deliveries");
      if (details) details.open = true;
      jumpTo(m);
      input.focus({preventScroll:true});
    });
    strip.append(tool("x", "Cancel reply", cancelReply));
    return strip;
  }
  function composeReply(refresh = false) {
    const m = current();
    // Never switch a focused reply to a room send if its source disappears.
    const r = selected ? null : room();
    // Keep the native input, IME session, open emoji picker and unsaved tag
    // edits alive while delivery receipts or other messages are changing.
    const identity = JSON.stringify(m
      ? [m.id, m.text, m.name, m.chat_tag, m.needs_input, m.resolution, m.fields, editing,
          editing && [m.tags, settings.tag_versions]]
      : r);
    if (refresh && input.isConnected && composition === identity) return;
    composition = identity;
    compose.replaceChildren();
    input.removeAttribute("aria-describedby");
    if (selected && !m) {
      const note = el("div", null, "reply-caption");
      note.append(el("span", "Original message unavailable."), tool("x", "Cancel reply", cancelReply));
      compose.append(note);
      return;
    }
    if (!m && !r) {
      if (page?.messages.length) compose.append(el("p", "Choose Reply on a message to respond to its chat.", "muted"));
      return;
    }
    if (r && !r.direct && (!r.names.length || !r.route.expected)) {
      compose.append(el("p", "No active chats assigned to #" + r.route.tag + ". You can still reply to individual messages.", "muted"));
      return;
    }
    if (m?.secret_entry) {
      if (editing) api.tagsFor(m, compose);
      const note = el("div", null, "reply-caption");
      note.append(el("span", "Gent Secrets · Private requests never accept chat replies."),
        tool("x", "Close private request", cancelReply));
      compose.append(note);
      return;
    }
    const draftId = (m || r).id;
    const d = api.draftFor(draftId);
    d.extra ??= [];
    const destination = r && JSON.stringify(r.route);
    const changed = r && d.destination && d.destination !== destination;
    const target = m && (m.chat_tag ? "#" + m.chat_tag : m.name);
    const box = el("div", null, "compose-box");
    box.append(r ? rooms.audience(r) : replyStrip(m));
    // Let long forms and attachments scroll between the quote and input.
    const extras = m ? el("div", null, "reply-extras") : box;
    if (m) box.append(extras);
    if (m && editing) {
      const tags = el("div", null, "reply-form");
      api.tagsFor(m, tags);
      extras.append(tags);
    }
    if (m && needsForm(m)) {
      const form = el("div", null, "reply-form");
      api.composer(form, m, true);
      extras.append(form);
    }
    const bar = el("div", null, "compose-bar");
    const send = button("", async () => {
      if (!box.isConnected || (current() || room())?.id !== draftId) return;
      await api.submit(r || m, r ? "room" : "text");
      // Keep typing in a room after sending. Never steal focus from another view.
      if (r && room()?.id === r.id && !current() && !root.hidden &&
          document.activeElement === document.body) input.focus({ preventScroll: true });
    }, "send");
    send.append(icon("arrow-up", 19));
    send.title = r ? "Send to " + r.to : needsForm(m)
      ? "Reply only to " + target + " without form answers" : "Reply only to " + target;
    send.setAttribute("aria-label", send.title);
    function update() {
      d.text = input.value;
      const empty = !d.text.trim() && !d.extra.length;
      if (r && !changed) d.destination = empty ? null : destination;
      send.disabled = !!changed || empty;
      input.style.height = "auto";
      input.style.height = Math.min(144, input.scrollHeight) + "px";
    }
    input.rows = 1;
    input.maxLength = 32768;
    const label = r ? "Message " + r.to : "Reply only to " + target;
    input.placeholder = label + "…";
    input.setAttribute("aria-label", label);
    if (m) input.setAttribute("aria-describedby", "reply-details");
    input.value = d.text;
    input.oninput = update;
    const files = el("input");
    files.type = "file";
    files.multiple = true;
    files.hidden = true;
    window.gentMessageCompose(box, input, files, (added) => {
      if (!box.isConnected || !added.length) return;
      for (const file of added) {
        if (file.size > 32 * 1024 * 1024 || d.extra.length >= 4) {
          fail(Error("Choose up to four files, at most 32 MiB each."));
          break;
        }
        d.extra.push({ file, upload: api.uuid() });
      }
      if (r && d.extra.length) d.destination ??= destination;
      if ((current() || room())?.id === draftId) {
        composeReply();
        input.focus({ preventScroll:true });
      }
    }, send);
    const emojis = el("div", null, "emoji");
    emojis.hidden = true;
    for (const char of ["👍", "👎", "✅", "🎉", "👋", "😄", "❤️", "👀", "🚀", "🙏"]) {
      emojis.append(
        button(char, () => {
          input.setRangeText(char, input.selectionStart, input.selectionEnd, "end");
          emojis.hidden = true;
          update();
          input.focus();
        }),
      );
    }
    bar.append(
      tool("plus", "Attach files", () => files.click()),
      files,
      input,
      tool("smile", "Emoji", () => {
        emojis.hidden = !emojis.hidden;
        if (m && !emojis.hidden) extras.scrollTop = extras.scrollHeight;
      }),
      send,
    );
    if (changed) {
      const review = el("div", "Recipients changed while you were writing.", "room-review");
      review.append(button("Use these recipients", () => {
        d.destination = destination;
        composeReply();
        input.focus();
      }));
      box.append(review);
    }
    for (const item of d.extra) {
      const row = el("div", null, "attachment file-chip");
      row.append(icon("paperclip", 15), el("strong", item.file.name),
        el("span", item.file.size.toLocaleString() + " bytes"));
      row.append(
        tool("x", "Remove " + item.file.name, () => {
          d.extra.splice(d.extra.indexOf(item), 1);
          composeReply();
        }),
      );
      extras.append(row);
    }
    extras.append(emojis);
    box.append(bar);
    compose.append(box);
    update();
  }
  function fetchPage(nextSettings) {
    const {pending, ...filters} = query;
    return Promise.all([
      pending ? api.questionPage(filters, depth, nextSettings) :
        api.pageThrough(filters, depth, "activity", revealAfterLoad || current()),
      mutationVersion,
      sentPage(),
      pages.get(questions),
    ]);
  }
  function load(config, [next, version, sent, prior], directory) {
    // A page fetched before a read or deletion can contain stale rows.
    if (version !== mutationVersion) return reload();
    // A background snapshot may have reached the badge after this page
    // started reading. Don't let a late answer hide its questions.
    const snapshot = pages.get(questions);
    if (needsInput() && snapshot && prior !== snapshot && overview) {
      if (config.revision < overview.revision || config.handling_revision < overview.handling_revision) return reload();
      if (config.revision === overview.revision && config.handling_revision === overview.handling_revision)
        next = withLatest(next, snapshot);
    }
    // A peer may have deleted this filter while its messages were loading.
    // The separate Chats view can always show history by chat ID.
    if ((query.tag && !Object.hasOwn(config.tags, query.tag)) ||
        (query.chat && !center().chat() && !config.chats[query.chat]?.chat_tag)) {
      reset();
      pages.clear();
      return reload();
    }
    // Keep the existing controls, selection and focus if the cached result
    // was current. A jump must still locate its target.
    const inlineReplies = query.pending && !query.search && config.question_replies;
    const unchanged =
      !updateSent(inlineReplies ? next : sent) &&
      renderedKey === viewKey() &&
      page &&
      !jump &&
      !revealAfterLoad &&
      settings?.revision === config.revision && settings.handling_revision === config.handling_revision &&
      settings.reaction_revision === config.reaction_revision &&
      settings.incomplete === config.incomplete &&
      JSON.stringify(next) === JSON.stringify(sourcePage);
    secrets.reconcile(next.messages);
    if (next.loaded) depth = next.loaded;
    if (sent && secrets.waitingThread()) secrets.reconcile(sent.messages);
    remember(key(), next);
    if (unchanged) {
      outbox.reconcile(page.messages);
      livePage = page;
      checkVisible();
      return;
    }
    agents = directory.filter((c) => config.chats[c.id]?.chat_tag);
    return render(config, next, false);
  }
  function questionGroup(ids) {
    // Keep the latest exchange above the composer only while it is the
    // chronological end of the feed. A newer question (including one in
    // the same thread) puts earlier replies back in their saved section.
    const firstAnswer = new Map();
    for (const m of sentHere.values()) {
      if (!m.question_id) continue;
      const first = firstAnswer.get(m.question_id);
      if (!first || api.byTime(m, first) < 0) firstAnswer.set(m.question_id, m);
    }
    let lastUnrelated;
    if (sentHere.size) {
      for (const m of ids.values()) {
        const answer = firstAnswer.get(m.question_id);
        if (sentHere.has(m.id) || (answer && api.byTime(m, answer) >= 0)) continue;
        if (!lastUnrelated || api.byTime(m, lastUnrelated) > 0) lastUnrelated = m;
      }
    }
    return m => {
      if (sentHere.size && (!lastUnrelated || api.byTime(m, lastUnrelated) > 0)) return null;
      // Inherit only the section, including during optimistic handling.
      // A reply never gains a question's controls, read state or badge.
      return (ids.get(m.question_id) || m).needs_input;
    };
  }
  function render(config, next, cached, changed) {
    settings = config;
    sourcePage = next;
    next = filtered(next);
    for (const m of next.messages)
      if (settings.chats[m.chat]?.chat_tag && !agents.some((a) => a.id === m.chat))
        agents.push({ id: m.chat, name: m.name });
    const ids = new Map(next.messages.map(m => [m.id, m]));
    const extra = sentHere.size
      ? [...sentHere.values()].filter(m => !removing.has(m.id) && !ids.has(m.id))
      : [];
    if (extra.length) {
      next = {...next, messages:next.messages.concat(extra)};
      for (const m of extra) ids.set(m.id, m);
    }
    const reading = jump ? null : api.readingPosition(feed, changed);
    const fields = () => [
      ...compose.querySelectorAll(".reply-form input,.reply-form select,.reply-form textarea"),
    ];
    const activeField = fields().indexOf(document.activeElement);
    const position = document.activeElement?.selectionStart;
    const restore = input === document.activeElement;
    const range = [input.selectionStart, input.selectionEnd];
    page = next;
    livePage = cached ? null : page;
    renderedKey = viewKey();
    const group = query.pending && !query.search && questionGroup(ids);
    const messages = api.timeline(next.messages, group);
    const rows = [];
    if (page.next && !query.pending) rows.push(button("Earlier messages", () => {
      depth++;
      return reload();
    }, "earlier"));
    rooms.append(rows, messages, {
      feed, selected, group, config:settings, article, changed, filtered:!!(query.search || query.pending),
      parent(m) {
        if (removing.has(m.reply_to)) return;
        const p = ids.get(m.reply_to);
        return p && p.chat === m.chat && p.thread === m.thread ? p : m.parent;
      },
    });
    if (!cached && !changed) outbox.reconcile(page.messages);
    rows.push(...outbox.rows());
    if (secrets.receipt()) rows.push(secrets.receipt());
    if (!rows.length) rows.push(emptyFeed());
    const restoreSelection = window.gentMessageSelection(feed);
    const keep = new Set(rows);
    for (const row of [...feed.children]) if (!keep.has(row)) row.remove();
    let cursor = feed.firstChild;
    for (const row of rows) {
      if (row !== cursor) feed.insertBefore(row, cursor);
      else cursor = cursor.nextSibling;
    }
    root.classList.add("activity");
    chatHeading(center().chat());
    if (compose.parentNode !== root)
      root.replaceChildren(pageTitle, chatHeader, api.error, feed, removal, compose);
    if (config.incomplete) api.error.textContent = "Inbox storage is full. Some messages may be missing.";
    composeReply(true);
    outbox.controls();
    // Restore the previous width before measuring wrapped messages.
    if (!changed) {
      center().drawSide();
      center().layout();
    }
    api.placeReader(feed, reading);
    anchored = !reading;
    jump = false;
    if (savedScroll != null) {
      feed.scrollTop = savedScroll;
      anchored = feed.scrollHeight - feed.scrollTop - feed.clientHeight <= 2;
      savedScroll = undefined;
    }
    if (restore && input.isConnected && document.activeElement !== input) {
      input.focus({ preventScroll: true });
      input.setSelectionRange(...range);
    }
    const field = fields()[activeField];
    if (field && field !== document.activeElement) {
      field.focus({ preventScroll: true });
      if (position != null && field.selectionStart != null) field.setSelectionRange(position, position);
    }
    if (getSelection()?.isCollapsed) restoreSelection?.();
    if (!cached) {
      if (revealAfterLoad) {
        const id = revealAfterLoad.id;
        revealAfterLoad = null;
        if (!reveal(id)) api.error.textContent = "Original message unavailable.";
      }
      checkVisible();
    }
  }
  function emptyFeed() {
    const blank = el("div", null, "feed-empty");
    if (query.search) {
      blank.append(icon("search", 36), el("h2", "No matching messages"), button("Clear search", () => {
        clearTimeout(queryTimer);
        search.value = "";
        search.focus();
        return applySearch();
      }));
    } else if (query.pending) {
      blank.append(icon("circle-help", 36), el("h2", "No questions need input"));
    } else {
      const target = room();
      blank.append(icon("inbox", 36), el("h2", "No messages here"));
      if (target?.names.length) blank.append(el("p", "Start a conversation with " + target.to + "."));
      else if (target) blank.append(el("p", "No connected chats have this tag."));
      else if (!agents.some(a => api.tags.enabled(settings.chats[a.id])))
        blank.append(el("p", "Use the Inbox settings cog above to connect a chat."));
    }
    return blank;
  }
  function dockMessage(m, action, heading) {
    const card = el("div", null, "quick-row");
    card.dataset.id = m.id;
    // The dock repaints on unrelated updates. Only reuse the open menu's
    // trigger when the same account, panel and message are still present.
    const open = window.gentMenu.trigger(
      JSON.stringify([api.scope(), "quick-row", m]),
      () => button("", action, "open-message"),
    );
    open.append(heading);
    const text = el("div", null, "rich-text");
    text.dataset.messageText = "quick-row:" + m.id;
    text.append(format(m));
    card.append(open, text);
    if (!m.user) card.append(readControl(m));
    card.onclick = (event) => {
      if (event.target.closest("button,label,[role=link],pre,.md-spoiler") || !getSelection()?.isCollapsed) return;
      open.click();
    };
    bindMessage(card, [m], () => [
      { title: "Show in Inbox", run: () => open.click() },
    ], open);
    return card;
  }
  function inspector(dock) {
    const m = current();
    const publisher = m?.chat || query.chat;
    const linked = publisher && center().board(publisher);
    if (linked) {
      const head = el("div", null, "card-line");
      const refresh = tool("refresh-cw", "Request linked dashboard update", () => {
        window.gentDashboards.update(linked.agent);
        refresh.disabled = true;
      });
      refresh.disabled = center().stale() || !!linked.refresh_pending;
      head.append(el("h2", "Linked dashboard"), refresh);
      dock.append(head, window.gentCompact.render(linked, center().openBoard));
    }
    if (center().stale()) dock.append(el("p", "Dashboard data may be out of date.", "muted"));
    center().recent(dock, linked?.agent);
    if (!dock.childElementCount)
      dock.append(el("h2", "Dashboards"), el("p", "No visible dashboards.", "muted"));
  }
  function expired() {
    const due = api.entryExpired;
    if (quickRows.some(due) || pages.get(questions)?.messages.some(due)) lastRevision = null;
    return page?.messages.some(due);
  }
  let syncing;
  async function sync(info) {
    const same = state => state && ["inbox","revision","handling_revision","reaction_revision"]
      .every(k => state[k] === info[k]);
    if (same(lastRevision)) return;
    if (overview && overview.inbox !== info.inbox) {
      clearCache();
      center().overview({ inbox: info.inbox });
    }
    // Don't double-count a local change observed before its RPC returns.
    if (handling().length) return;
    // A poll can arrive before its predecessor's reads finish. Repeatedly
    // superseding those reads can starve the sidebar on slow connections.
    if (syncing?.version === generation && syncing.filter === quickFilter && same(syncing.info))
      return syncing.result;
    const version = ++generation;
    const result = loadOverview(info, version);
    syncing = {version, info, filter:quickFilter, result};
    try {
      await result;
    } finally {
      if (syncing?.version === version) syncing = null;
    }
  }
  async function loadOverview(info, version) {
    try {
      const totals = await call("overview");
      if (version !== generation || totals.inbox !== info.inbox) return;
      // Read after the count so every counted arrival is already committed.
      // Warm only the first page of each group, even in a hidden window.
      const startup = api.previewSettings();
      const [recent, pending, initial] = await Promise.all([
        call("activity"),
        api.questionPage({}, 1, startup),
        startup,
      ]);
      if (version !== generation || initial.inbox !== info.inbox) return;
      settings ??= initial;
      quickRows = quickFilter ? pending.messages.filter(m => !m.question_id) : recent.messages;
      outbox.reconcile(quickRows, true);
      remember(all, recent);
      remember(questions, pending);
      quickError = null;
      overview = totals;
      lastRevision = {...info};
      if (needsInput() && !api.editor() && !root.hidden && renderedKey === viewKey() && sourcePage) {
        const mounted = new Set(sourcePage.messages.map(m => m.id));
        if (settings.revision < totals.revision || settings.handling_revision < totals.handling_revision ||
            pending.messages.some(m => m.needs_input && !mounted.has(m.id))) {
          render(settings, withLatest(sourcePage, pending), true);
        }
      }
      center().overview(totals);
    } catch (e) {
      if (version !== generation) return;
      lastRevision = undefined;
      quickError = e.message;
      center().overview(overview || { inbox: info.inbox });
    }
  }
  function reveal(id) {
    const post = rooms.rowFor(id);
    if (!post?.isConnected) return false;
    post.scrollIntoView({block:post.offsetHeight > feed.clientHeight ? "start" : "center"});
    anchored = feed.scrollHeight - feed.scrollTop - feed.clientHeight <= 2;
    feed.querySelector(".located")?.classList.remove("located");
    post.classList.add("located");
    clearTimeout(post.highlightTimer);
    post.highlightTimer = setTimeout(() => post.classList.remove("located"), 2200);
    return true;
  }
  function jumpTo(message, leaveFilter = false) {
    window.gentHistory.record();
    revealAfterLoad = null;
    if (!leaveFilter && reveal(message.id)) return;
    // A filtered result may refer to an ordinary message outside that
    // filter. Keep the room and let Back restore the exact search or list.
    if (query.pending || query.search) {
      const {pending, search, ...room} = query;
      reset();
      query = room;
    }
    revealAfterLoad = message;
    return reload();
  }
  function quickPanel(dock, totals) {
    const filters = api.group();
    for (const [key, label] of [
      ["", "All"],
      ["pending", "Needs input"],
    ]) {
      const b = button(label, async () => {
        if (quickFilter === key) return;
        quickFilter = key;
        const pool = (pages.get(key ? questions : all) || pages.get(all))?.messages || [];
        quickRows = pool.filter(m => !key || m.handled != null || m.question || m.secret_entry);
        lastRevision = null;
        center().paintDock();
        await sync(await call("revision"));
      });
      b.setAttribute("aria-pressed", String(quickFilter === key));
      if (key) b.append(badge(totals[key]));
      filters.append(b);
    }
    dock.append(filters);
    if (quickError) dock.append(el("p", quickError, "muted"));
    const visibleRows = quickRows.filter(m => !removing.has(m.id)).map(projected);
    if (!visibleRows.length && !quickError)
      dock.append(el("p", overview ? "No messages here." : "Checking Inbox…", "muted"));
    const recent = api.timeline(visibleRows, quickFilter === "pending" && (m => m.needs_input)).slice(-4);
    for (const m of recent) {
      const review = async () => {
        center().navigate("inbox");
        target(m);
        await reload();
      };
      const who = el("span", null, "post-head");
      who.append(avatar(m.chat, m.user), m.user ? window.gentOwner.label() : el("strong", m.name), api.when(m));
      const row = dockMessage(m, review, who);
      if (m.needs_input) row.append(el("small", "Needs input", "attention"));
      // Only the last visible question can offer an inline answer. Render the
      // whole prompt. Recheck focus, clipping and current state on every tap.
      if (
        m === recent.at(-1) &&
        standalone(m) &&
        m.fields[0].kind === "yes_no" &&
        m.text.length < 360 &&
        m.fields[0].label.length < 160
      ) {
        const card = el("div", null, "quick-question");
        if (m.fields[0].label !== m.text) row.append(el("strong", m.fields[0].label));
        const bar = api.group();
        const visible = () => {
          const r = card.getBoundingClientRect(),
            d = dock.getBoundingClientRect();
          return (
            api.focused() &&
            card.isConnected &&
            r.top >= Math.max(0, d.top) &&
            r.bottom <= Math.min(innerHeight, d.bottom) &&
            r.left >= d.left &&
            r.right <= d.right &&
            row.scrollWidth <= row.clientWidth &&
            !document.body.classList.contains("dashboard-fullscreen")
          );
        };
        api.quick(m, bar, async (value) => {
          if (!visible()) return review();
          const result = await outbox.checkQuestion(m, () => call("list", { thread: m.thread }));
          if (!result || !card.isConnected) return;
          if (!visible() || !result.messages.some((item) => item.id === m.id && item.needs_input))
            return review();
          await api.submit(m, "choice", value, true);
        });
        card.append(row, bar);
        dock.append(card);
      } else dock.append(row);
    }
    dock.append(button("Open full Inbox", () => center().navigate("inbox"), "open-full"));
  }
  return {
    bindTag,
    inRoom,
    visiblePosts,
    plainText,
    clearPrivateEntry: secrets.clear,
    expired,
    invalidate,
    forgetMessages,
    tagDeleted(name, chat) {
      invalidate();
      if (chat ? query.chat === chat && !center().chat() : query.tag === name) reset();
    },
    settingsChanged(config, directory) {
      settings = config;
      agents = directory.filter((c) => config.chats[c.id]?.chat_tag);
      center().drawSide();
    },
    load,
    preview,
    clearCache,
    fetchPage,
    expandQuestions() {
      if (!query.pending || !sourcePage?.next || depth > 1) return false;
      depth = Infinity;
      return true;
    },
    cancelSearch() {
      clearTimeout(queryTimer);
      search.value = query.search || "";
    },
    idle: reader.idle,
    leave() {
      reader.idle();
      reader.reset();
      // A new visit follows the latest message. History navigation supplies
      // its own position via restore() and takes precedence.
      jump = true;
      secrets.clear();
      this.cancelSearch();
    },
    editor: api.editor,
    openSettings: () => api.configure(center().chat()?.id || query.chat),
    reset,
    target,
    channel,
    boardLinks,
    chatHeading,
    endTagEdit: card => {
      if (!card.isConnected) return;
      editing = false;
      composeReply();
    },
    navigation,
    savingHandling: () => handling().length > 0,
    inspector,
    sync,
    quickPanel,
    outbox,
    enqueue(job) {
      const m = job.m;
      const focused = input === document.activeElement;
      const here = !job.background && !root.hidden && !api.editor();
      // A send never changes the filter, search or recipient.
      // Show replies excluded by a list only for this visit. Background
      // quick actions must not take over a different conversation.
      if (here) {
        secrets.clearReceipt();
        job.inView = !!(query.search || query.pending);
        if (job.mode !== "choice" && (current() || room())?.id === m.id) {
          selected = "";
          editing = false;
          redraw();
        }
      }
      outbox.enqueue(job);
      if (here) {
        anchored = true;
        jump = false;
      }
      if (here && focused && input.isConnected) input.focus({preventScroll:true});
    },
    snapshot: () => ({
      query: { ...query },
      selected,
      depth,
      scroll: feed.scrollTop,
    }),
    restore(saved) {
      reset();
      query = api.tags.isAll(saved.query.tag) ? {} : { ...saved.query };
      search.value = query.search || "";
      selected = saved.selected;
      depth = saved.depth;
      savedScroll = saved.scroll;
    },
    home: () => channel({}),
  };
};
