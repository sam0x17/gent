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
      if (conversation) return m.thread === conversation;
      if (!m.route && center().chat()?.id === m.chat) return true;
      if (m.route && (room()?.id === m.id || (m.chat && query.chat === m.chat))) return true;
      // An unconfirmed reply is also recoverable from its original list.
      if (error && page?.messages.some(p => p.id === m.id)) return true;
      return !query.chat && !query.tag && !query.pending && !query.unread && !query.search &&
        (!!m.route || !!error);
    },
    rowFor(j) {
      const row = el("article", null, "post");
      const body = el("div", null, "post-content");
      const heading = el("div", null, "post-head");
      heading.append(window.gentOwner.label(), api.when({ at: Date.now() / 1000 }));
      if (!j.m.route) body.append(el("div", "↳ " + api.excerpt(j.m, 100), "quote"));
      const text = el("div", null, "post-text rich-text");
      text.append(format({text:j.preview}));
      body.append(heading, text);
      for (const file of j.attachments) body.append(attachment(file));
      row.append(avatar(j.m.chat, true), body);
      return {row, body, heading};
    },
    edit(m, draft) {
      if (m.route ? room()?.id !== m.id : ![page, thread].some(p => p?.messages.some(row => row.id === m.id)))
        throw Error("Open the original conversation to edit this message.");
      api.restoreDraft(m.id, draft);
      selected = m.route ? "" : m.id;
      selectedMessage = m.route ? null : m;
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
    threadDepth = 1,
    queryTimer;
  let selected,
    selectedMessage,
    conversation,
    thread,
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
  const roots = () => !center().chat() && !query.pending && !query.unread && !query.search;
  const key = () => JSON.stringify([query, depth, !!center().chat()]);
  // Fetching older pages expands this view. Keep its rows mounted while
  // loading instead of replacing them with a preview of the first page.
  const viewKey = () => conversation || JSON.stringify([query, !!center().chat()]);
  const all = JSON.stringify([{}, 1, false]);
  let savedScroll, renderedKey, returnPage, revealAfterLoad;

  // A question list or root-only room can never include its outgoing
  // replies. Keep only this visit's confirmed copies outside the page
  // cache. They never change pagination, badge counts or Back history.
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
    const jobs = outbox.inView();
    const waiting = [...sentHere.values()].filter(m => ["pending","at_node"].includes(m.delivery));
    // A request can move out of Unread or off the first Handled page.
    // Refresh its status without making that thread the active view.
    const privateThread = secrets.waitingThread();
    if (!jobs.length && !waiting.length && !privateThread) return;
    const threads = new Set([...jobs.map(j => j.m.thread), ...waiting.map(m => m.thread)]);
    if (privateThread) threads.add(privateThread);
    const thread = threads.size === 1 && [...threads][0];
    return (thread ? call("list", {thread}) : call("activity")).catch(() => null);
  }
  function updateSent(sent) {
    if (!sent) return false;
    const jobs = outbox.inView();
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
    if (data.messages.length > 128) return;
    pages.delete(id);
    pages.set(id, data);
    if (pages.size > 16) pages.delete(pages.keys().next().value);
  }
  function preview(config) {
    const id = key();
    const opened = conversation && pages.get(conversation);
    const exact = returnPage || (conversation && sourcePage) || pages.get(id);
    returnPage = null;
    const pool = pages.get(all) || pages.get("recent");
    const matches = (m) =>
      (!query.chat || m.chat === query.chat) &&
      (!query.tag || m.tags.includes(query.tag)) &&
      (!roots() || !m.reply_to || m.reply_count != null) &&
      (!query.pending || m.handled != null || m.question || m.secret_entry) &&
      (!query.unread || (!m.user && !m.read));
    const partial = pool && !query.search && pool.messages.filter(matches);
    const next = exact || (partial?.length && { messages: partial, next: null }) ||
      (conversation && {messages:[]});
    if (renderedKey === viewKey() && page && root.classList.contains("activity")) {
      if (jump) {
        feed.scrollTop = feed.scrollHeight;
        anchored = true;
      }
      return;
    }
    if (config && next) {
      // Show the clicked message and its known replies synchronously, even
      // if the current filter excludes other parts of the conversation.
      let preview = opened;
      if (conversation) {
        const messages = opened ? [...opened.messages] : next.messages.filter(m => m.thread === conversation);
        if (selectedMessage?.thread === conversation) {
          const index = messages.findIndex(m => m.id === selectedMessage.id);
          if (index === -1) messages.unshift(selectedMessage);
          else messages[index] = selectedMessage;
        }
        // The thread response has no room-level reply counters. Give
        // cached rows the same shape so a fresh page can keep text,
        // links and checkboxes under the pointer as replies arrive.
        preview = { ...opened, messages: messages.map(m => {
          if (m.reply_count == null) return m;
          const { reply_count, unread_replies, ...message } = m;
          return message;
        }) };
      }
      render(config, next, preview, true);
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
  let sourcePage, sourceThread, mutationVersion = 0;
  const reading = new Map();
  function filtered(source) {
    if (!source || !removing.size) return source;
    return { ...source, messages: source.messages.filter(m => !removing.has(m.id)) };
  }
  function repaintMessages() {
    removal.textContent = removing.size ? "Deleting…" : "";
    if (!root.hidden && !api.editor() && sourcePage && page)
      render(settings, sourcePage, conversation ? sourceThread : null, true);
    else center().paintDock();
  }
  async function removeMessages(inbox, ids) {
    if (ids.some(id => removing.has(id))) return;
    const target = ids.includes(selected) ? current() : null;
    const view = viewKey();
    if (target) {
      selected = "";
      selectedMessage = null;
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
    for (const id of ids) removing.delete(id);
    removal.textContent = removing.size ? "Deleting…" : "";
    outbox.forget(ids);
    for (const id of ids) sentHere.delete(id);
    quickRows = quickRows.filter(m => !ids.has(m.id));
    for (const source of new Set([page, thread, sourcePage, sourceThread, ...pages.values()]))
      if (source) source.messages = source.messages.filter(m => !ids.has(m.id));
    if (ids.has(selected)) {
      selected = "";
      editing = false;
      selectedMessage = null;
    }
    if (thread && !thread.messages.length && !thread.next) conversation = thread = sourceThread = null;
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
    generation++;
    reset();
  }
  function reset() {
    leaveView();
    reader.reset();
    secrets.clear();
    returnPage = savedScroll = renderedKey = revealAfterLoad = undefined;
    clearTimeout(queryTimer);
    search.value = "";
    query = {};
    depth = threadDepth = 1;
    editing = false;
    sourcePage = sourceThread = page = thread = selectedMessage = selected = conversation = null;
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
      query.unread !== next.unread ||
      query.pending !== next.pending ||
      query.search ||
      conversation ||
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
    selected = conversation = thread = selectedMessage = null;
    editing = false;
    return reload();
  }
  search.oninput = () => {
    clearTimeout(queryTimer);
    queryTimer = setTimeout(applySearch, 220);
  };
  function target(m) {
    reset();
    selected = m.id;
    selectedMessage = m;
    conversation = m.thread;
    center().overlayOff();
  }
  function current() {
    return (conversation ? thread : page)?.messages.find(m => m.id === selected);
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
            (key ? query[key] === value : !query.pending && !query.unread && !query.tag && !query.chat),
        ),
      );
      if (!key) b.setAttribute("aria-label", "#all-messages");
      b.title = who ? [name, who.node, who.id].join(" · ") : name;
      if (tag) b.dataset.color = tone || "blue";
      if (tag) bindTag(b, name, who?.id);
      b.append(icon(glyph), el("span", name), badge(n));
      side.append(b);
    };
    filter("Needs input", "pending", true, totals.pending, "circle-help");
    filter("Unread", "unread", true, totals.unread, "bell");

    filter("all-messages", null, null, null, "hash");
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
    else if (query.unread) center().title("Unread", "bell");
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
    return api.messageFlags(m, value => mark(m, value, "handled").catch(fail), reading);
  }
  function paintFlags(id, flag, value, saving) {
    for (const node of document.querySelectorAll(".message-flags [data-flag], .reactions[data-flag]"))
      if (node.dataset.message === id && node.dataset.flag === flag) api.paintFlag(node, value, saving);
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
    paintFlags(m.id, flag, desired, true);
    if (active) {
      active.desired = desired;
      return;
    }
    const job = { desired };
    reading.set(key, job);
    let saved = flag === "reaction" ? m.reaction ?? null : !!m[flag];
    try {
      while (saved !== job.desired) {
        const value = job.desired;
        if (receipt) {
          await receipt;
          receipt = null;
        } else if (flag === "handled") await call("handle", {message_id:m.id, handled:value});
        else if (flag === "reaction") await call("react", {inbox, message_id:m.id, reaction:value});
        else await call(value ? "read" : "unread", {message_id:m.id});
        if (reading.get(key) !== job || api.scope() !== inbox) return;
        saved = value;
        m[flag] = value;
        for (const rows of new Set([quickRows, ...[page, thread, sourcePage, sourceThread, ...pages.values()]
          .map(p => p?.messages)])) {
          const copy = rows?.find(row => row.id === m.id);
          if (copy) {
            copy[flag] = value;
            if (flag === "handled") copy.needs_input = !value;
          }
        }
        if (saved && flag !== "reaction") api.clearAlerts(new Set([m.id]));
        // Reject any page or dock read begun before this write.
        mutationVersion++;
        generation++;
        lastRevision = undefined;
      }
    } finally {
      if (reading.get(key) === job) {
        reading.delete(key);
        paintFlags(m.id, flag, saved, false);
        void api.refresh();
      }
    }
  }
  let livePage, seenTimer;
  // Neither index should be swept by ordinary room activity. In Unread
  // a deliberate hover can read just the message under the pointer.
  const inRoom = () => (conversation || (!query.search && !query.unread)) &&
    !root.hidden && !api.editor() && api.focused();
  function visiblePosts(hover) {
    const target = !conversation && query.unread && !query.search && hover?.closest("article.post");
    if ((!inRoom() && !target) || !page || page !== livePage || renderedKey !== viewKey() ||
        settings?.inbox !== api.scope()) return new Set();
    const visible = api.visibleBodies(feed, ".post .post-text", hover);
    if (!target) return visible;
    return new Set(visible.has(target.dataset.id) ? [target.dataset.id] : []);
  }
  const reader = api.trackReading(hover => {
    const visible = visiblePosts(hover);
    const caughtUp = (conversation || query.chat || query.tag) && api.atEnd(feed, visible);
    return (conversation ? thread : page)?.messages.filter(m =>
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
      const updates = (conversation ? thread : page).messages.filter(m => visible.has(m.id) &&
        !m.user && !m.needs_input && !m.question && !m.secret_entry);
      if (updates.length) api.clearAlerts(new Set(updates.map(m => m.id)));
    }, 300);
  }
  feed.addEventListener("scroll", checkVisible, {passive:true});
  window.addEventListener("focus", checkVisible);
  document.addEventListener("visibilitychange", checkVisible);
  document.addEventListener("close", checkVisible, true);
  new ResizeObserver(checkVisible).observe(feed);
  function select(m, showThread = false) {
    const opening = showThread && conversation !== m.thread;
    if (opening) { reader.reset(); window.gentHistory.record(); leaveView(); }
    editing = false;
    selected = m.id;
    selectedMessage = m;
    if (opening) {
      clearTimeout(queryTimer);
      conversation = m.thread;
      threadDepth = 1;
      jump = true;
      center().overlayOff();
      void reload();
    } else {
      if (conversation !== m.thread) conversation = thread = null;
      redraw();
      center().overlayOff();
    }
    if (!m.secret_entry && !needsForm(m)) input.focus({ preventScroll: true });
  }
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
    if (foot.firstChild.classList.contains("has-replies")) foot.firstChild.after(b);
    else foot.prepend(b);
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
    chatHeader.hidden = !chat && !conversation;
    chatHeader.classList.toggle("thread-heading", !!conversation);
    chatHeader.replaceChildren();
    if (conversation) {
      const back = button("Back", () => {
        if (!window.gentHistory.back()) return channel(query);
      }, "thread-back");
      back.setAttribute("aria-label", "Back to previous view");
      back.prepend(icon("chevron-right", 15));
      const who = current() || thread?.messages[0];
      chatHeader.append(back, icon("messages-square", 17), el("strong", "Thread"));
      if (who) chatHeader.append(el("span", who.chat_tag ? "#" + who.chat_tag : who.name, "muted"));
    } else if (chat) {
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
  function article(m, byId, counts) {
    const row = el("article", null, "post");
    row.setAttribute("aria-label", m.user ? "You" : m.name);
    row.dataset.id = m.id;
    row.dataset.active = String(m.id === selected);
    const content = el("div", null, "post-content");
    const heading = el("div", null, "post-head");
    heading.append(m.user ? window.gentOwner.label() : el("strong", m.name), api.when(m));
    if (m.user && !m.reply_to) heading.append(el("small", m.chat_tag ? "to" : "to " + m.name));
    heading.append(...api.tags.badges(m, byTag));
    if (!m.secret_entry && api.status(m)) heading.append(el("small", api.status(m), m.needs_input ? "attention" : ""));
    if (!m.user) heading.append(readControl(m));
    if (m.reply_to) {
      const p = byId.get(m.reply_to);
      const summary = p ? (p.user ? "You" : p.name) + "  " + api.excerpt(p, 100)
        : "In reply to " + m.reply_to.slice(0, 8);
      const quote = api.selectable(el("div", summary, "quote"), () => {
        if (!conversation) revealAfterLoad = (p || m).id;
        select(p || m, true);
        reveal();
      });
      quote.dataset.messageText = "quote:" + m.id;
      quote.prepend(icon("corner-up-left", 14));
      content.append(quote);
    }
    const body = format(m);
    // A message containing links must not hide those links under a button role.
    const text = api.selectable(el("div", null, "post-text rich-text"), () => select(m, true),
      body.querySelector("[role],button,pre,table,ul,ol,blockquote,h1,h2,h3,h4,h5,h6") ? null : "button");
    text.dataset.messageText = m.id;
    text.append(body);
    content.append(heading, text);
    for (const f of m.attachments) content.append(attachment(f));
    choices(m, content);
    content.append(postTools(m, counts, row, text));
    row.append(avatar(m.chat, m.user), content);
    return row;
  }
  function postTools(m, counts, row, target = row) {
    if (target === row) row.tabIndex = 0;
    const foot = el("div", null, "post-tools");
    const replies = m.reply_count ?? (m.id === m.thread ? (counts.get(m.thread) ?? 1) - 1 : 0);
    const discussion = button(
      replies > 0 ? replies + (replies === 1 ? " reply" : " replies") : "Thread",
      () => select(m, true),
    );
    if (replies > 0) discussion.classList.add("has-replies");
    if (m.unread_replies > 0) discussion.append(badge(m.unread_replies));
    discussion.prepend(icon("messages-square", 14));
    discussion.classList.add("thread-link");
    if (!m.user) foot.append(api.reactions(m,
      value => mark(m, value, "reaction").catch(fail), reading.get("reaction" + m.id)));
    foot.append(discussion);
    boardLink(foot, m);
    const edit = button("Tags", async () => {
      await select(m);
      editing = true;
      composeReply();
    });
    edit.prepend(icon("tag", 13));
    const reply = button(needsForm(m) ? "Answer" : "Reply", () => select(m));
    foot.append(edit);
    if (!m.secret_entry) foot.append(reply);
    bindMessage(row, [m], () => [
      ...(m.secret_entry ? [] : [{ title: reply.textContent, run: () => reply.click() }]),
      { title: "Open thread", run: () => discussion.click() },
      { title: "Edit message tags…", run: () => edit.click() },
    ], target);
    return foot;
  }
  let composition;
  function composeReply(refresh = false) {
    const m = current();
    const r = m || conversation ? null : room();
    // Keep the native input, IME session, open emoji picker and unsaved tag
    // edits alive while delivery receipts or other messages are changing.
    const identity = JSON.stringify(m
      ? [m.id, m.text, m.name, m.chat_tag, m.needs_input, m.resolution, m.fields, editing,
          editing && [m.tags, settings.tag_versions]]
      : r);
    if (refresh && input.isConnected && composition === identity) return;
    composition = identity;
    compose.replaceChildren();
    if (!m && !r) {
      if ((conversation ? thread : page)?.messages.length) compose.append(el("p", "Choose a message to reply.", "muted"));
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
        tool("x", "Close private request", () => {
          selected = "";
          selectedMessage = null;
          editing = false;
          redraw();
        }));
      compose.append(note);
      return;
    }
    const draftId = (m || r).id;
    const d = api.draftFor(draftId);
    d.extra ??= [];
    const destination = r && JSON.stringify(r.route);
    const changed = r && d.destination && d.destination !== destination;
    const target = m && (m.chat_tag ? "#" + m.chat_tag : m.name);
    const caption = r ? rooms.audience(r) : el("div", null, "reply-caption");
    if (m) caption.append(
      icon("reply", 15),
      el("span", "Reply only to"),
      el("strong", target),
      el("span", api.excerpt(m, 80), "reply-excerpt"),
      tool("x", "Cancel reply", () => {
        selected = "";
        selectedMessage = null;
        editing = false;
        redraw();
        if (input.isConnected) input.focus();
      }),
    );
    const box = el("div", null, "compose-box");
    if (m && editing) {
      const tags = el("div", null, "reply-form");
      api.tagsFor(m, tags);
      compose.append(tags);
    }
    if (m && needsForm(m)) {
      const form = el("div", null, "reply-form");
      api.composer(form, m, true);
      compose.append(form);
    }
    const bar = el("div", null, "compose-bar");
    const send = button("", async () => {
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
      }),
      send,
    );
    box.append(caption);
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
      box.append(row);
    }
    box.append(emojis, bar);
    compose.append(box);
    update();
  }
  function fetchPage() {
    const {pending, ...filters} = query;
    return Promise.all([
      pending ? api.questionPage(filters, depth) : api.pageThroughActivity({...filters, roots:roots()}, depth),
      conversation ? api.pageThrough({ thread: conversation }, threadDepth, "list", selectedMessage) : null,
      mutationVersion,
      !conversation && sentPage(),
    ]);
  }
  function load(config, [next, opened, version, sent], directory) {
    // A page fetched before a read or deletion can contain stale rows.
    if (version !== mutationVersion) return reload();
    // A peer may have deleted this filter while its messages were loading.
    // The separate Chats view can always show history by chat ID.
    if ((query.tag && !Object.hasOwn(config.tags, query.tag)) ||
        (query.chat && !center().chat() && !config.chats[query.chat]?.chat_tag)) {
      reset();
      pages.clear();
      return reload();
    }
    // Keep the existing controls, selection and focus if the cached result
    // was current. A partial preview must still acquire its reply target.
    const unchanged =
      !updateSent(sent) &&
      renderedKey === viewKey() &&
      page &&
      !jump &&
      (selected != null || !next.messages.length) &&
      settings?.revision === config.revision && settings.handling_revision === config.handling_revision &&
      settings.reaction_revision === config.reaction_revision &&
      settings.incomplete === config.incomplete &&
      JSON.stringify([next, opened]) === JSON.stringify([sourcePage, sourceThread]);
    secrets.reconcile(next.messages);
    if (opened) secrets.reconcile(opened.messages);
    if (sent && secrets.waitingThread()) secrets.reconcile(sent.messages);
    remember(key(), next);
    if (opened) {
      threadDepth = opened.loaded;
      remember(conversation, opened);
    }
    if (unchanged) {
      outbox.reconcile((opened || next).messages);
      livePage = page;
      checkVisible();
      return;
    }
    agents = directory.filter((c) => config.chats[c.id]?.chat_tag);
    return render(config, next, opened, false);
  }
  function render(config, next, opened, cached) {
    settings = config;
    sourcePage = next;
    sourceThread = opened;
    next = filtered(next);
    opened = filtered(opened);
    for (const m of next.messages)
      if (settings.chats[m.chat]?.chat_tag && !agents.some((a) => a.id === m.chat))
        agents.push({ id: m.chat, name: m.name });
    const originals = next.messages;
    const extra = !conversation && sentHere.size
      ? [...sentHere.values()].filter(m => !removing.has(m.id) && !next.messages.some(p => p.id === m.id))
      : [];
    if (extra.length) next = {...next, messages:next.messages.concat(extra)};
    const reading = jump ? null : api.readingPosition(feed);
    const fields = () => [
      ...compose.querySelectorAll(".reply-form input,.reply-form select,.reply-form textarea"),
    ];
    const activeField = fields().indexOf(document.activeElement);
    const position = document.activeElement?.selectionStart;
    const restore = input === document.activeElement;
    const range = [input.selectionStart, input.selectionEnd];
    page = next;
    livePage = cached ? null : page;
    thread = opened;
    if (!cached && sourceThread && !sourceThread.next && !sourceThread.messages.length &&
        !outbox.hasThread(conversation)) {
      thread = conversation = selectedMessage = null;
    }
    if (removing.has(selected)) { selected = ""; selectedMessage = null; }
    if (!cached && selected && !current()) {
      selected = "";
      editing = false;
      selectedMessage = null;
    }
    renderedKey = viewKey();
    const shown = conversation ? thread || {messages:[]} : page;
    const grouped = query.pending && !conversation && !query.search;
    const messages = api.timeline(conversation ? shown.messages : originals, grouped);
    if (extra.length) messages.push(...api.timeline(extra));
    if (!conversation && selected == null && (!cached || pages.has(key()))) {
      const latest = grouped ? messages.at(-1) : page.messages.find(m => !m.user) || page.messages[0];
      selected = room() ? "" : latest?.id;
    }
    if (current()) selectedMessage = current();
    feed.classList.toggle("thread-feed", !!conversation);
    feed.setAttribute("aria-label", conversation ? "Thread messages" : "Inbox messages");
    const rows = [];
    if (shown.next)
      rows.push(
        button(
          "Earlier messages",
          () => {
            if (conversation) threadDepth++;
            else depth++;
            return reload();
          },
          "earlier",
        ),
      );
    const ids = new Map(),
      counts = new Map();
    for (const m of shown.messages) {
      ids.set(m.id, m);
      if (!conversation) counts.set(m.thread, (counts.get(m.thread) || 0) + 1);
    }
    rooms.append(rows, messages, {
      feed, counts, selected, ids, grouped, config:settings, article:m => article(m, ids, counts),
    });
    if (!cached) outbox.reconcile(shown.messages);
    rows.push(...outbox.rows());
    if (secrets.receipt()) rows.push(secrets.receipt());
    if (!rows.length)
      rows.push(conversation ? el("p", removing.size ? "Deleting message…" : "Loading thread…",
        "feed-empty muted") : emptyFeed());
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
    center().drawSide();
    center().layout();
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
      if (conversation && selected && revealAfterLoad === selected) reveal();
      revealAfterLoad = null;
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
    } else if (query.unread) {
      blank.append(icon("bell", 36), el("h2", "You’re all caught up"));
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
      { title: "Open thread", run: () => open.click() },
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
    if (quickRows.some(due)) lastRevision = null;
    return page?.messages.some(due) || thread?.messages.some(due);
  }
  async function sync(info) {
    const revision = JSON.stringify([info.revision, info.handling_revision, info.reaction_revision]);
    if (overview && overview.inbox === info.inbox && lastRevision === revision) return;
    if (overview && overview.inbox !== info.inbox) {
      clearCache();
      center().overview({ inbox: info.inbox });
    }
    const version = ++generation;
    try {
      const [totals, recent] = await Promise.all([
        call("overview"),
        quickFilter === "pending" ? api.questionPage({}, 1) : call("activity", quickFilter ? { [quickFilter]: true } : {}),
      ]);
      if (version !== generation || totals.inbox !== info.inbox) return;
      quickRows = recent.messages || [];
      outbox.reconcile(quickRows, true);
      if (!quickFilter) remember("recent", recent);
      quickError = null;
      overview = totals;
      lastRevision = revision;
      center().overview(totals);
    } catch (e) {
      if (version !== generation) return;
      quickRows = [];
      quickError = e.message;
      center().overview({ inbox: info.inbox });
    }
  }
  function reveal() {
    const post = feed.querySelector('[data-active="true"]');
    const details = post?.closest(".deliveries");
    if (details) details.open = true;
    post?.scrollIntoView({ block: "nearest" });
  }
  function quickPanel(dock, totals) {
    const filters = api.group();
    for (const [key, label] of [
      ["", "All"],
      ["pending", "Needs input"],
      ["unread", "Unread"],
    ]) {
      const b = button(label, async () => {
        if (quickFilter === key) return;
        quickFilter = key;
        const pool = (pages.get("recent") || pages.get(all))?.messages || [];
        quickRows = pool.filter((m) => !key || (key === "pending" ? m.handled != null || m.question || m.secret_entry : !m.read && !m.user));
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
    const visibleRows = quickRows.filter(m => !removing.has(m.id));
    if (!visibleRows.length && !quickError)
      dock.append(el("p", overview ? "No messages here." : "Checking Inbox…", "muted"));
    const recent = api.timeline(visibleRows, quickFilter === "pending").slice(-4);
    for (const m of recent) {
      const review = async () => {
        center().navigate("inbox");
        target(m);
        await reload();
        if (root.hidden || selected !== m.id || conversation !== m.thread) return;
        reveal();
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
    reveal,
    boardLinks,
    chatHeading,
    threadOpen: () => !!conversation,
    endTagEdit: card => {
      if (!card.isConnected) return;
      editing = false;
      composeReply();
    },
    navigation,
    inspector,
    sync,
    quickPanel,
    outbox,
    enqueue(job) {
      const m = job.m;
      const focused = input === document.activeElement;
      const here = !job.background && !root.hidden && !api.editor();
      // A send never changes the filter, thread, search or recipient.
      // Show replies excluded by a list only for this visit. Background
      // quick actions must not take over a different conversation.
      if (here) {
        secrets.clearReceipt();
        job.inView = !conversation && (!!query.search || (!m.route && !center().chat()));
        if (job.mode !== "choice" && (current() || room())?.id === m.id) {
          editing = false;
          composeReply();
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
      conversation,
      depth,
      threadDepth,
      scroll: feed.scrollTop,
    }),
    restore(saved) {
      // Even a long paginated feed that exceeds the cache is still
      // available when we pop its thread. Keep history itself ID-only.
      const previous = conversation && !saved.conversation &&
        key() === JSON.stringify([saved.query, saved.depth, !!center().chat()]) ? sourcePage : null;
      reset();
      returnPage = previous;
      query = api.tags.isAll(saved.query.tag) ? {} : { ...saved.query };
      search.value = query.search || "";
      selected = saved.selected;
      conversation = saved.conversation;
      depth = saved.depth;
      threadDepth = saved.threadDepth;
      savedScroll = saved.scroll;
    },
    home: () => channel({}),
  };
};
