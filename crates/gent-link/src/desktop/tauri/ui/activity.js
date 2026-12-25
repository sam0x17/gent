// Desktop presentation for the shared Inbox client. Drafts, submissions,
// file validation, alert delivery and routing settings live in inbox.js.
window.gentActivity = (api) => {
  const { el, byId } = window.gentUI;
  const { icon, tool, avatar, badge } = window.gentIcons;
  const { root, call, button, fail, reload } = api;
  const center = () => window.gentCenter;
  const bindMessage = window.gentMessageActions(api, {
    scope: () => settings?.inbox || overview?.inbox,
    async refresh() {
      invalidate();
      if (!root.hidden && !api.editor()) await reload();
      await sync(await call("revision"));
    },
  });
  const rooms = window.gentRooms(api, { postTools, attachment, byTag, bindMessage });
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
      anchored = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 32;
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
    fromPanel,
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
  const key = () => JSON.stringify([query, depth]);
  const all = JSON.stringify([{}, 1]);
  let savedScroll, renderedKey;
  function remember(id, data) {
    if (data.messages.length > 128) return;
    pages.delete(id);
    pages.set(id, data);
    if (pages.size > 16) pages.delete(pages.keys().next().value);
  }
  function preview(config) {
    const id = key();
    const opened = conversation && pages.get(conversation);
    const exact = pages.get(id);
    const pool = pages.get(all);
    const matches = (m) =>
      (!query.chat || m.chat === query.chat) &&
      (!query.tag || m.tags.includes(query.tag)) &&
      (!query.pending || m.needs_input) &&
      (!query.unread || (!m.user && !m.read));
    const partial = pool && !query.search && pool.messages.filter(matches);
    const next = exact || (partial?.length && { messages: partial, next: null });
    if (renderedKey === id && page && root.classList.contains("activity")) {
      if (conversation && !thread) {
        thread = opened || { messages: page.messages.filter((m) => m.thread === conversation) };
        redraw();
      }
    } else if (config && next) {
      render(config, next, opened, true);
    } else {
      page = null;
      compose.replaceChildren();
      feed.replaceChildren(el("p", "Loading messages…", "feed-empty muted"));
      root.classList.add("activity");
      chatHeading(center().chat());
      root.replaceChildren(pageTitle, chatHeader, api.error, feed, compose);
      center().drawSide();
      center().paintDock();
    }
  }
  function invalidate() {
    generation++;
    pages.clear();
    lastRevision = renderedKey = undefined;
  }
  function forgetMessages(ids) {
    invalidate();
    quickRows = quickRows.filter(m => !ids.has(m.id));
    for (const source of [page, thread])
      if (source) source.messages = source.messages.filter(m => !ids.has(m.id));
    if (ids.has(selected)) {
      selected = "";
      editing = false;
      fromPanel = null;
    }
    if (thread && !thread.messages.length && !thread.next) conversation = thread = null;
    center().paintDock();
  }
  function clearCache() {
    pages.clear();
    settings = null;
    agents = [];
    quickRows = [];
    overview = null;
    generation++;
    reset();
  }
  function reset() {
    savedScroll = renderedKey = undefined;
    clearTimeout(queryTimer);
    search.value = "";
    query = {};
    depth = threadDepth = 1;
    editing = false;
    page = thread = fromPanel = selected = conversation = null;
    jump = true;
    feed.replaceChildren();
    compose.replaceChildren();
  }
  function channel(next) {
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
  search.oninput = () => {
    clearTimeout(queryTimer);
    queryTimer = setTimeout(() => {
      query.search = search.value.trim();
      depth = 1;
      jump = true;
      selected = conversation = fromPanel = null;
      editing = false;
      reload();
    }, 220);
  };
  function target(m) {
    reset();
    selected = m.id;
    fromPanel = m;
    conversation = m.thread;
  }
  function sent(m) {
    if (root.hidden) return;
    if (m.route) {
      if (room()?.id === m.id) {
        renderedKey = undefined;
        jump = true;
      }
      return;
    }
    if (selected !== m.id) return;
    if (room() && !conversation) {
      selected = "";
      fromPanel = null;
      jump = true;
      editing = false;
      return;
    }
    // Keep subsequent replies in the thread the user was writing in,
    // even if another chat posted while the upload was running.
    selected = m.id;
    fromPanel = m;
    jump = true;
    editing = false;
  }
  function current() {
    return thread?.messages.find((m) => m.id === selected) || page?.messages.find((m) => m.id === selected);
  }
  function needsForm(m) {
    return m.needs_input && m.fields.length && !standalone(m);
  }
  function standalone(m) {
    return m.needs_input && m.fields.length === 1 && ["yes_no", "single"].includes(m.fields[0].kind);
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
      b.title = who ? [name, who.node, who.id].join(" · ") : name;
      if (tone) b.dataset.color = tone;
      if (tag) bindTag(b, name, who?.id);
      b.append(who && !tone ? avatar(who.id) : icon(glyph), el("span", name), badge(n));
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
    const routing = button("Inbox settings", () => api.configure(query.chat), "side-option");
    routing.setAttribute("aria-current", String(editor === "Inbox settings"));
    routing.prepend(icon("settings-2"));
    side.append(routing);
    center().title(
      editor ||
        settings?.chats[query.chat]?.chat_tag?.name ||
        agents.find((a) => a.id === query.chat)?.name ||
        query.tag ||
        (query.pending ? "Needs input" : query.unread ? "Unread" : "all-messages"),
    );
  }
  function redraw() {
    for (const row of feed.querySelectorAll("article"))
      row.dataset.active = String(row.dataset.id === selected);
    composeReply();
    center().paintDock();
  }
  async function mark(m) {
    if (m && !m.read && !root.hidden && api.focused()) {
      await call("read", { message_id: m.id });
      m.read = true;
      for (const a of feed.querySelectorAll("article"))
        if (a.dataset.id === m.id) a.querySelector(".red-dot")?.remove();
    }
  }
  async function select(m, showThread = false) {
    if (api.busy()) return;
    if (showThread && conversation !== m.thread) window.gentHistory?.record();
    editing = false;
    selected = m.id;
    fromPanel = m;
    if (showThread) {
      conversation = m.thread;
      threadDepth = 1;
      center().showPanel();
      const fresh = reload();
      reveal();
      await fresh;
      if (root.hidden || conversation !== m.thread || selected !== m.id) return;
      reveal();
    } else {
      if (conversation !== m.thread) conversation = thread = null;
      redraw();
    }
    if (!showThread) center().overlayOff();
    if (!needsForm(m)) input.focus({ preventScroll: true });
    await mark(m);
  }
  function choices(m, node) {
    if (!standalone(m)) return;
    const choices = api.group();
    choices.classList.add("inline-choices");
    if (m.fields[0].label !== m.text) choices.append(el("strong", m.fields[0].label));
    api.quick(m, choices, (v) => api.submit(m, "choice", v));
    node.append(choices);
  }
  function attachment(file) {
    const line = el("div", file.name + " · " + file.byte_length.toLocaleString() + " bytes", "attachment");
    line.prepend(icon("paperclip", 15));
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
    chatHeader.hidden = !chat;
    chatHeader.replaceChildren();
    if (chat) {
      const label = el("div");
      label.append(
        el("h1", chat.name),
        el("span", [chat.provider, chat.node].filter(Boolean).join(" · "), "muted"),
      );
      chatHeader.append(
        avatar(chat.id),
        label,
        button("Inbox settings", () => api.configure(chat.id)),
      );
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
    heading.append(el("strong", m.user ? "You" : m.name), api.when(m));
    if (m.user && !m.reply_to) heading.append(el("small", m.chat_tag ? "to" : "to " + m.name));
    heading.append(...api.tags.badges(m, byTag));
    if (!m.read) heading.append(el("i", null, "red-dot"));
    if (api.status(m)) heading.append(el("small", api.status(m), m.needs_input ? "attention" : ""));
    if (m.reply_to) {
      const p = byId.get(m.reply_to);
      const summary = p ? (p.user ? "You" : p.name) + "  " + p.text.slice(0, 100)
        : "In reply to " + m.reply_to.slice(0, 8);
      const quote = api.selectable(el("div", summary, "quote"), () => select(m, true));
      quote.dataset.messageText = "quote:" + m.id;
      quote.prepend(icon("corner-up-left", 14));
      content.append(quote);
    }
    const body = api.tags.text(m.text, byTag);
    // A message containing links must not hide those links under a button role.
    const text = api.selectable(el("div", null, "post-text"), () => select(m),
      body.childElementCount ? null : "button");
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
    const replies = counts.get(m.thread) - 1;
    const discussion = button(
      replies > 0 ? replies + (replies === 1 ? " reply" : " replies") : "Thread",
      () => select(m, true),
    );
    if (replies > 0) discussion.classList.add("has-replies");
    discussion.prepend(icon("messages-square", 14));
    foot.append(discussion);
    boardLink(foot, m);
    const edit = button("Tags", async () => {
      await select(m);
      editing = true;
      composeReply();
    });
    edit.prepend(icon("tag", 13));
    const reply = button(needsForm(m) ? "Answer" : "Reply", () => select(m));
    foot.append(edit, reply);
    bindMessage(row, [m], () => [
      { title: reply.textContent, run: () => reply.click() },
      { title: "Open thread", run: () => discussion.click() },
      { title: "Edit message tags…", run: () => edit.click() },
    ], target);
    return foot;
  }
  function composeReply() {
    const m = current();
    const r = m ? null : room();
    compose.replaceChildren();
    if (!m && !r) {
      if (page?.messages.length) compose.append(el("p", "Choose a message to reply.", "muted"));
      return;
    }
    if (r && !r.direct && (!r.names.length || !r.route.expected)) {
      compose.append(el("p", "No active chats assigned to #" + r.route.tag + ". You can still reply to individual messages.", "muted"));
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
      el("span", m.text.slice(0, 80), "reply-excerpt"),
      tool("x", "Cancel reply", () => {
        selected = "";
        fromPanel = conversation = thread = null;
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
    input.onkeydown = (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        if (!send.disabled && !e.repeat) send.click();
      }
    };
    const files = el("input");
    files.type = "file";
    files.multiple = true;
    files.hidden = true;
    files.onchange = () => {
      for (const file of files.files) {
        if (file.size > 32 * 1024 * 1024 || d.extra.length >= 4) {
          fail(Error("Choose up to four files, at most 32 MiB each."));
          break;
        }
        d.extra.push({ file, upload: api.uuid() });
      }
      if (r && d.extra.length) d.destination ??= destination;
      if ((current() || room())?.id === draftId) composeReply();
    };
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
      const row = el("div", item.file.name, "attachment");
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
    return Promise.all([
      api.pageThroughActivity({ ...query }, depth),
      conversation ? api.pageThrough({ thread: conversation }, threadDepth) : null,
    ]);
  }
  function load(config, [next, opened], directory) {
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
      renderedKey === key() &&
      page &&
      !jump &&
      !editing &&
      (selected != null || !next.messages.length) &&
      settings?.revision === config.revision &&
      settings.incomplete === config.incomplete &&
      JSON.stringify([next, opened]) === JSON.stringify([page, thread]);
    remember(key(), next);
    if (opened) remember(conversation, opened);
    if (unchanged) return;
    agents = directory.filter((c) => config.chats[c.id]?.chat_tag);
    return render(config, next, opened, false);
  }
  function render(config, next, opened, cached) {
    settings = config;
    renderedKey = key();
    for (const m of next.messages)
      if (settings.chats[m.chat]?.chat_tag && !agents.some((a) => a.id === m.chat))
        agents.push({ id: m.chat, name: m.name });
    const prev = feed.scrollHeight - feed.scrollTop;
    const oldY = feed.scrollTop;
    const tail = page?.messages.at(-1)?.id;
    const bottom = jump || anchored || prev - feed.clientHeight < 32;
    const fields = () => [
      ...compose.querySelectorAll(".reply-form input,.reply-form select,.reply-form textarea"),
    ];
    const activeField = fields().indexOf(document.activeElement);
    const position = document.activeElement?.selectionStart;
    const restore = input === document.activeElement;
    const range = [input.selectionStart, input.selectionEnd];
    page = next;
    thread = opened;
    if (!cached && opened && !opened.next && !opened.messages.length) {
      thread = conversation = fromPanel = null;
    }
    if (!cached && selected && !current()) {
      if (fromPanel && fromPanel.id === selected && !opened) {
        conversation = fromPanel.thread;
        return reload();
      }
      selected = "";
      editing = false;
      fromPanel = null;
    }
    if (selected == null && (!cached || pages.has(renderedKey)))
      selected = room() ? "" : (page.messages.find((m) => !m.user) || page.messages[0])?.id;
    if (current()) fromPanel = current();
    const rows = document.createDocumentFragment();
    if (page.next)
      rows.append(
        button(
          "Earlier messages",
          () => {
            depth++;
            return reload();
          },
          "earlier",
        ),
      );
    const ids = new Map(),
      counts = new Map();
    for (const m of page.messages) {
      ids.set(m.id, m);
      counts.set(m.thread, (counts.get(m.thread) || 0) + 1);
    }
    rooms.append(rows, page, feed, counts, selected, m => article(m, ids, counts));
    if (!page.messages.length) {
      const blank = el("div", null, "feed-empty");
      blank.append(
        icon("inbox", 36),
        el(
          "h2",
          query.pending
            ? "No questions need input"
            : query.unread
              ? "You’re all caught up"
              : "No messages here",
        ),
        el(
          "p",
          query.search
            ? "Try a different search."
            : room()?.names.length
              ? "Start a conversation with " + room().to + "."
              : "Tag a chat in Inbox settings to receive its questions and updates.",
        ),
        button("Inbox settings", () => api.configure(query.chat)),
      );
      rows.append(blank);
    }
    const restoreSelection = window.gentMessageSelection(feed);
    feed.replaceChildren(rows);
    root.classList.add("activity");
    chatHeading(center().chat());
    root.replaceChildren(pageTitle, chatHeader, api.error, feed, compose);
    if (config.incomplete) api.error.textContent = "Inbox storage is full. Some messages may be missing.";
    composeReply();
    feed.scrollTop = bottom
      ? feed.scrollHeight
      : tail === page.messages.at(-1)?.id
        ? oldY
        : feed.scrollHeight - prev;
    anchored = bottom;
    jump = false;
    if (savedScroll != null) {
      feed.scrollTop = savedScroll;
      anchored = feed.scrollHeight - feed.scrollTop - feed.clientHeight < 32;
      savedScroll = undefined;
    }
    if (restore && input.isConnected) {
      input.focus({ preventScroll: true });
      input.setSelectionRange(...range);
    }
    const field = fields()[activeField];
    if (field) {
      field.focus({ preventScroll: true });
      if (position != null && field.selectionStart != null) field.setSelectionRange(position, position);
    }
    center().drawSide();
    center().paintDock();
    restoreSelection?.();
  }
  function dockMessage(m, style, action, heading) {
    const card = el("div", null, style);
    const open = button("", action, "open-message");
    open.append(heading);
    const text = el("p");
    text.dataset.messageText = style + ":" + m.id;
    text.append(api.tags.text(m.text, byTag));
    card.append(open, text);
    card.onclick = (event) => {
      if (event.target.closest("button,.ib-inline") || !getSelection()?.isCollapsed) return;
      open.click();
    };
    bindMessage(card, [m], () => [
      { title: style === "quick-row" ? "Open thread" : needsForm(m) ? "Answer" : "Reply", run: () => open.click() },
    ], open);
    return card;
  }
  function inspector(dock) {
    const m = current();
    if (conversation && thread) {
      const head = el("div", null, "card-line");
      head.append(
        el("h2", "Thread"),
        tool("x", "Close thread", () => {
          window.gentHistory?.record();
          conversation = thread = null;
          if (!page.messages.some((a) => a.id === selected)) selected = "";
          redraw();
        }),
      );
      dock.append(head);
      if (thread.next)
        dock.append(
          button("Earlier replies", () => {
            threadDepth++;
            return reload();
          }),
        );
      for (const entry of thread.messages.slice().reverse()) {
        const who = el("span");
        who.append(el("strong", entry.user ? "You" : entry.name), api.when(entry));
        const b = dockMessage(entry, "thread-item", () => select(entry), who);
        b.setAttribute("aria-current", String(entry.id === selected));
        for (const f of entry.attachments) b.append(attachment(f));
        dock.append(b);
      }
      if (m && !page.messages.some((a) => a.id === m.id)) choices(m, dock);
      return;
    }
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
  async function sync(info) {
    if (overview && overview.inbox === info.inbox && lastRevision === info.revision) return;
    if (overview && overview.inbox !== info.inbox) {
      clearCache();
      center().overview({ inbox: info.inbox });
    }
    const version = ++generation;
    try {
      const [totals, recent] = await Promise.all([
        call("overview"),
        call("activity", quickFilter ? { [quickFilter]: true } : {}),
      ]);
      if (version !== generation || totals.inbox !== info.inbox) return;
      quickRows = recent.messages || [];
      if (!quickFilter) remember(all, recent);
      quickError = null;
      overview = totals;
      lastRevision = info.revision;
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
    const threadItem = byId("dock").querySelector('.thread-item[aria-current="true"]');
    threadItem?.scrollIntoView({ block: "nearest" });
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
        const pool = pages.get(all)?.messages || [];
        quickRows = pool.filter((m) => !key || (key === "pending" ? m.needs_input : !m.read && !m.user));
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
    if (!quickRows.length && !quickError)
      dock.append(el("p", overview ? "No messages here." : "Checking Inbox…", "muted"));
    for (const m of quickRows.slice(0, 4)) {
      const review = async () => {
        if (api.busy()) return;
        center().navigate("inbox");
        target(m);
        center().showPanel();
        await reload();
        if (root.hidden || selected !== m.id || conversation !== m.thread) return;
        reveal();
        await mark(m);
      };
      const who = el("span", null, "post-head");
      who.append(avatar(m.chat, m.user), el("strong", m.user ? "You" : m.name), api.when(m));
      if (!m.read) who.append(el("i", null, "red-dot"));
      const row = dockMessage(m, "quick-row", review, who);
      if (m.needs_input) row.append(el("small", "Needs input", "attention"));
      // Only the first question can offer an inline answer. Render the
      // whole prompt. Recheck focus, clipping and current state on every tap.
      if (
        m === quickRows[0] &&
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
          try {
            const result = await call("list", { thread: m.thread });
            if (!visible() || !result.messages.some((item) => item.id === m.id && item.needs_input))
              return review();
            await api.submit(m, "choice", value);
            await sync(await call("revision"));
          } catch (e) {
            await review();
            throw e;
          }
        });
        card.append(row, bar);
        dock.append(card);
      } else dock.append(row);
    }
    dock.append(button("Open full Inbox", () => center().navigate("inbox"), "open-full"));
  }
  return {
    bindTag,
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
    cancelSearch: () => clearTimeout(queryTimer),
    reset,
    target,
    channel,
    reveal,
    mark,
    boardLinks,
    chatHeading,
    threadOpen: () => !!conversation,
    endTagEdit: () => {
      editing = false;
      composeReply();
    },
    navigation,
    inspector,
    sync,
    quickPanel,
    sent,
    snapshot: () => ({
      query: { ...query },
      selected,
      conversation,
      depth,
      threadDepth,
      scroll: feed.scrollTop,
    }),
    restore(saved) {
      reset();
      query = { ...saved.query };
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
