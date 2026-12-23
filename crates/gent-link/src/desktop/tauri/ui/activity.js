// Desktop presentation for the shared Inbox client. Drafts, submissions,
// file validation, alert delivery and routing settings live in inbox.js.
window.gentActivity = (api) => {
  const { el, byId } = window.gentUI;
  const { icon, tool, avatar, badge } = window.gentIcons;
  const { root, call, button, fail, reload } = api;
  const center = () => window.gentCenter;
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

  function reset() {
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
    if (root.hidden || selected !== m.id) return;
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
    const filter = (name, key, value, n, glyph, who) => {
      const b = button("", () => channel(key ? { [key]: value } : {}), "side-option");
      b.setAttribute(
        "aria-current",
        String(key ? query[key] === value : !query.pending && !query.unread && !query.tag && !query.chat),
      );
      b.title = who ? [name, who.node, who.id].join(" · ") : name;
      b.append(who ? avatar(who.id) : icon(glyph), el("span", name), badge(n));
      side.append(b);
    };
    filter("Needs input", "pending", true, totals.pending, "circle-help");
    filter("Unread", "unread", true, totals.unread, "bell");
    side.append(el("h4", "Channels"));
    filter("all-messages", null, null, null, "hash");
    for (const tag of Object.keys(settings?.tags || {})) filter(tag, "tag", tag, totals.tags?.[tag], "hash");
    side.append(el("h4", "Agents"));
    for (const a of agents) filter(a.name, "chat", a.id, totals.chats?.[a.id], null, a);
    const routing = button("Inbox settings", () => api.configure(query.chat), "side-option");
    routing.prepend(icon("settings-2"));
    side.append(routing);
    center().title(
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
    editing = false;
    selected = m.id;
    fromPanel = m;
    if (showThread) {
      conversation = m.thread;
      threadDepth = 1;
      await reload();
      center().showPanel();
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
    const tools = feed.querySelectorAll(".post-tools");
    page.messages.forEach((m, i) => {
      const foot = tools[tools.length - i - 1];
      if (foot) boardLink(foot, m);
    });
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
  function article(m, byId, counts) {
    const row = el("article", null, "post");
    row.setAttribute("aria-label", m.user ? "You" : m.name);
    row.dataset.id = m.id;
    row.dataset.active = String(m.id === selected);
    const content = el("div", null, "post-content");
    const heading = el("div", null, "post-head");
    heading.append(el("strong", m.user ? "You" : m.name), api.when(m));
    for (const tag of m.tags) heading.append(el("small", "# " + tag));
    if (!m.read) heading.append(el("i", null, "red-dot"));
    if (api.status(m)) heading.append(el("small", api.status(m), m.needs_input ? "attention" : ""));
    if (m.reply_to) {
      const p = byId.get(m.reply_to);
      const quote = button(
        p ? (p.user ? "You" : p.name) + "  " + p.text.slice(0, 100) : "In reply to " + m.reply_to.slice(0, 8),
        () => select(m, true),
        "quote",
      );
      quote.prepend(icon("corner-up-left", 14));
      content.append(quote);
    }
    const text = button(
      m.text,
      () => {
        if (getSelection()?.isCollapsed !== false) return select(m);
      },
      "post-text",
    );
    text.setAttribute("aria-label", (m.user ? "You" : m.name) + " · " + m.text.slice(0, 180));
    content.append(heading, text);
    for (const f of m.attachments) content.append(attachment(f));
    choices(m, content);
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
    foot.append(
      edit,
      button(needsForm(m) ? "Answer" : "Reply", () => select(m)),
    );
    content.append(foot);
    row.append(avatar(m.chat, m.user), content);
    return row;
  }
  function composeReply() {
    const m = current();
    compose.replaceChildren();
    if (!m) {
      if (page?.messages.length) compose.append(el("p", "Choose a message to reply.", "muted"));
      return;
    }
    const d = api.draftFor(m.id);
    d.extra ??= [];
    const caption = el("div", null, "reply-caption");
    caption.append(
      icon("reply", 15),
      el("span", "Replying to"),
      el("strong", m.name),
      el("span", m.text.slice(0, 80), "reply-excerpt"),
      tool("x", "Cancel reply", () => {
        selected = "";
        fromPanel = null;
        editing = false;
        redraw();
      }),
    );
    const box = el("div", null, "compose-box");
    if (editing) {
      const tags = el("div", null, "reply-form");
      api.tagsFor(m, tags);
      compose.append(tags);
    }
    if (needsForm(m)) {
      const form = el("div", null, "reply-form");
      api.composer(form, m, true);
      compose.append(form);
    }
    const bar = el("div", null, "compose-bar");
    const send = button("", () => api.submit(m, "text"), "send");
    send.append(icon("arrow-up", 19));
    send.title = needsForm(m) ? "Send free-text reply without form answers" : "Send reply";
    send.setAttribute("aria-label", send.title);
    function update() {
      d.text = input.value;
      send.disabled = !d.text.trim() && !d.extra.length;
      input.style.height = "auto";
      input.style.height = Math.min(144, input.scrollHeight) + "px";
    }
    input.rows = 1;
    input.maxLength = 32768;
    input.placeholder = needsForm(m) ? "Or reply in your own words…" : "Message " + m.name + "…";
    input.setAttribute("aria-label", "Reply to " + m.name);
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
      if (current()?.id === m.id) composeReply();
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
  async function load(config, valid) {
    const [next, opened, directory] = await Promise.all([
      api.pageThroughActivity(query, depth),
      conversation ? api.pageThrough({ thread: conversation }, threadDepth) : null,
      !settings ||
      settings.inbox !== config.inbox ||
      JSON.stringify(config.chats) !== JSON.stringify(settings.chats)
        ? api.send("directory")
        : null,
    ]);
    if (!valid()) return;
    settings = config;
    if (Array.isArray(directory)) agents = directory.filter((c) => config.chats[c.id]?.tags.length);
    for (const m of next.messages)
      if (!agents.some((a) => a.id === m.chat)) agents.push({ id: m.chat, name: m.name });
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
    if (selected && !current()) {
      if (fromPanel && fromPanel.id === selected && !opened) {
        conversation = fromPanel.thread;
        return reload();
      }
      selected = "";
    }
    if (selected == null) selected = (page.messages.find((m) => !m.user) || page.messages[0])?.id;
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
    for (const m of page.messages.slice().reverse()) rows.append(article(m, ids, counts));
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
            : "Tag a chat in Inbox settings to receive its questions and updates.",
        ),
        button("Inbox settings", () => api.configure(query.chat)),
      );
      rows.append(blank);
    }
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
  }
  function inspector(dock) {
    const m = current();
    if (conversation && thread) {
      const head = el("div", null, "card-line");
      head.append(
        el("h2", "Thread"),
        tool("x", "Close thread", () => {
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
        const b = button("", () => select(entry), "thread-item");
        b.setAttribute("aria-current", String(entry.id === selected));
        b.append(el("strong", entry.user ? "You" : entry.name), api.when(entry), el("p", entry.text));
        for (const f of entry.attachments) b.append(attachment(f));
        dock.append(b);
      }
      if (m && !page.messages.some((a) => a.id === m.id)) choices(m, dock);
      return;
    }
    const linked = m && center().board(m.chat);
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
    const version = ++generation;
    if (overview && overview.inbox !== info.inbox) {
      reset();
      settings = null;
      agents = [];
      quickRows = [];
      overview = null;
      center().overview({ inbox: info.inbox });
    }
    try {
      const [totals, recent] = await Promise.all([
        call("overview"),
        call("activity", quickFilter ? { [quickFilter]: true } : {}),
      ]);
      if (version !== generation || totals.inbox !== info.inbox) return;
      quickRows = recent.messages || [];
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
        quickFilter = key;
        lastRevision = null;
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
    for (const m of quickRows.slice(0, center().page() === "dashboard" ? 12 : 4)) {
      const review = async () => {
        if (api.busy()) return;
        center().navigate("inbox");
        target(m);
        await reload();
        await mark(m);
        center().showPanel();
        reveal();
      };
      const row = button("", review, "quick-row");
      const who = el("div", null, "post-head");
      who.append(avatar(m.chat, m.user), el("strong", m.user ? "You" : m.name), api.when(m));
      if (!m.read) who.append(el("i", null, "red-dot"));
      row.append(who, el("p", m.text));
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
    load,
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
    },
    navigation,
    inspector,
    sync,
    quickPanel,
    sent,
    home: () => channel({}),
  };
};
