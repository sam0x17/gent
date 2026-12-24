// Navigation shared by the directory, activity feed and dashboard gallery.
window.gentCenter = (() => {
  const { el, byId, button } = window.gentUI;
  const { icon, tool, badge, avatar } = window.gentIcons;
  const compact = window.gentCompact;
  const side = byId("side-list"),
    dock = byId("dock"),
    body = document.body;
  const toolbar = document.querySelector(".toolbar"),
    search = byId("activity-search");
  const inbox = () => window.gentInbox.desktop;
  const icons = {
    dashboard: "layout-dashboard",
    inbox: "inbox",
    chats: "messages-square",
    triggers: "clock",
    status: "activity",
    stats: "chart-no-axes-combined",
    settings: "settings",
    permissions: "shield-check",
    about: "circle-help",
  };
  let current,
    go,
    chat,
    chats = [],
    filteredChats = [],
    boardRows = [],
    scope,
    tally = {},
    stale = false;
  let sidebar,
    panel,
    panels,
    compactMode = false,
    stack = false;
  const foldedChatGroups = new Set(),
    seen = new Map(),
    changed = new Set();
  const wide = matchMedia("(min-width: 1130px)"),
    narrow = matchMedia("(max-width: 800px)");
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const appearance = byId("appearance");
  function save(edit) {
    window.gentUI.request("center", { edit }).catch(() => {});
  }
  function changeAppearance() {
    theme();
    save({ kind: "appearance", value: appearance.value });
  }
  function theme() {
    const night = appearance.value === "dark" || (appearance.value === "system" && dark.matches);
    document.documentElement.dataset.theme = night ? "dark" : "light";
    for (const img of document.querySelectorAll(".brand img,.about-identity img"))
      img.src = night ? "inkling-night.svg" : "inkling.svg";
    themeButton.replaceChildren(icon(night ? "sun" : "moon"));
    themeButton.title = "Switch to " + (night ? "light" : "dark") + " appearance";
    themeButton.setAttribute("aria-label", themeButton.title);
  }
  const themeButton = tool("monitor", "Appearance", () => {
    appearance.value = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
    changeAppearance();
  });
  const sideButton = tool("panel-left", "Toggle sidebar", () => {
    if (narrow.matches) panel = false;
    sidebar = !sideButton.matches('[aria-pressed="true"]');
    layout();
  });
  const panelButton = tool("panel-right", "Control Center", () => {
    if (narrow.matches) sidebar = false;
    panel = !panelButton.matches('[aria-pressed="true"]');
    layout();
  });
  function layout() {
    const feed = current === "inbox" || !!chat;
    const allowPanels = current !== "dashboard";
    sideButton.hidden = panelButton.hidden = !allowPanels;
    const showSide = allowPanels && (sidebar ?? (!narrow.matches && ["chats", "inbox"].includes(current)));
    const showDock = allowPanels && (panel ?? (wide.matches && current === "inbox"));
    byId("sidebar").hidden = !showSide;
    dock.hidden = !showDock;
    panels.layout();
    sideButton.setAttribute("aria-pressed", String(showSide));
    panelButton.setAttribute("aria-pressed", String(showDock));
    byId("search-box").hidden = !feed;
    panelButton.lastElementChild.hidden = current === "inbox";
    if (showDock) paintDock();
  }
  function decorate(id, tab, title) {
    tab.setAttribute("aria-label", title);
    tab.title = title;
    tab.replaceChildren(icon(icons[id], 21), el("span", title, "tab-name"));
  }
  function counts() {
    const n = tally.pending || tally.unread;
    const inboxTab = byId("tab-inbox");
    inboxTab.querySelector(".badge")?.remove();
    inboxTab.append(badge(n));
    inboxTab.title = "Inbox" + (n ? " (" + n + ")" : "");
    const tab = byId("tab-dashboard");
    tab.classList.toggle("has-updates", changed.size > 0);
    tab.title = changed.size ? "Dashboard (new updates)" : "Dashboard";
    if (changed.size) tab.setAttribute("aria-description", "New dashboard updates");
    else tab.removeAttribute("aria-description");
  }
  function navigate(id) {
    if (id === "chats" && chat) {
      window.gentHistory.record();
      inbox().reset();
      chat = null;
    }
    if (current === id) {
      if (id === "chats") display(id);
      if (id === "inbox") inbox().home();
    } else go(id);
  }
  function openChat(item) {
    window.gentHistory.record();
    if (current !== "chats") go("chats");
    chat = item;
    display("chats");
    inbox().channel({ chat: item.id });
  }
  function display(id) {
    if (current !== id) {
      panel = sidebar = undefined;
      if (current === "chats" && chat) inbox().reset();
      if (id !== "chats") chat = null;
      current = id;
    }
    body.dataset.page = id;
    byId("chats").hidden = id !== "chats" || !!chat;
    byId("inbox").hidden = id !== "inbox" && !chat;
    if (byId("inbox").hidden) window.gentInbox.leave();
    window.gentUI.checking();
    byId("tab-chats").setAttribute("aria-controls", chat ? "inbox" : "chats");
    byId("inbox").setAttribute("aria-labelledby", chat ? "tab-chats" : "tab-inbox");
    byId("brand-page").textContent =
      id === "dashboard" ? "Dashboards" : byId("tab-" + id).title.split(" (")[0];
    if (id === "dashboard") changed.clear();
    if (chat) inbox().chatHeading(chat);
    drawSide();
    layout();
    counts();
  }
  function title(name) {
    const title = byId("breadcrumb");
    title.replaceChildren(
      icon(current === "inbox" ? "hash" : icons[current], 19),
      el("strong", name || byId("brand-page").textContent),
    );
    if (chat) title.append(button("Directory", () => navigate("chats")));
  }
  function activeChats(rows) {
    const now = Date.now() / 1000;
    const recent = (timestamp) => (timestamp > now - 86400 && timestamp <= now + 60 ? timestamp : 0);
    return rows
      .filter((row) => row.state === "Registered")
      .map((row) => ({
        ...row,
        updated_at: Math.max(recent(row.last_activity_at), recent(tally.recent?.[row.id])),
      }))
      .filter((row) => row.updated_at)
      .sort((a, b) => b.updated_at - a.updated_at || a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  }
  function chatButton(item, shortcut = false) {
    const b = button("", () => openChat(item), shortcut ? "chat-shortcut" : "side-option");
    b.dataset.chat = item.id;
    window.gentMenu.bind(b, () => [
      { title: "Open Inbox messages", run: () => openChat(item) },
      { title: "Inbox settings…", run: () => window.gentInbox.configure(item.id) },
    ]);
    b.title = [item.name, item.node, item.provider, item.id].join(" · ");
    if (shortcut) {
      const label = el("span");
      label.append(el("strong", item.name), el("small", [item.node, item.provider].filter(Boolean).join(" · ")));
      const age = el("time", compact.age(item));
      const date = new Date(item.updated_at * 1000);
      age.dateTime = date.toISOString();
      age.title = date.toLocaleString();
      b.append(avatar(item.id), label, age);
    } else {
      b.setAttribute("aria-current", String(item.id === chat?.id));
      b.append(item.updated_at ? avatar(item.id) : icon("message-square"), el("span", item.name));
    }
    b.append(badge(tally.chats?.[item.id]));
    return b;
  }
  function drawShortcuts() {
    const list = byId("active-chats");
    const shortcuts = activeChats(filteredChats);
    const focus = list.contains(document.activeElement) && document.activeElement.dataset.chat;
    list.replaceChildren(...shortcuts.map((item) => chatButton(item, true)));
    if (!shortcuts.length) list.append(el("p", "No active chats in this view.", "muted"));
    if (focus) [...list.children].find((b) => b.dataset.chat === focus)?.focus({ preventScroll: true });
  }
  function chatGroup(name, rows) {
    const heading = el("h4"), list = el("div");
    const toggle = button("", () => {
      list.hidden = !list.hidden;
      if (list.hidden) foldedChatGroups.add(name);
      else foldedChatGroups.delete(name);
      toggle.setAttribute("aria-expanded", String(!list.hidden));
    });
    if (name === "Active chats") toggle.title = "Conversation activity in the past 24 hours";
    list.hidden = foldedChatGroups.has(name);
    toggle.setAttribute("aria-expanded", String(!list.hidden));
    toggle.append(icon("chevron-right", 13), name);
    heading.append(toggle);
    for (const item of rows) list.append(chatButton(item));
    side.append(heading, list);
  }
  let chatList;
  function drawSide() {
    // A conversation change updates the highlight. Avoid rebuilding every
    // chat button and SVG in large directories on each navigation.
    if (current === "chats" && chatList === chats) {
      title(chat?.name);
      for (const b of side.querySelectorAll("[data-chat]")) {
        const active = String(b.dataset.chat === chat?.id);
        if (b.getAttribute("aria-current") !== active) b.setAttribute("aria-current", active);
      }
      return;
    }
    chatList = current === "chats" ? chats : undefined;
    const y = side.scrollTop;
    side.replaceChildren();
    title(chat?.name);
    if (current === "inbox") inbox().navigation(side, tally);
    else if (current === "chats") {
      side.append(button("Directory", () => navigate("chats"), "side-option"));
      const active = activeChats(chats);
      if (active.length) chatGroup("Active chats", active);
      chatGroup("All chats", chats);
    } else if (current !== "dashboard") {
      for (const key of Object.keys(icons)) {
        const b = button(byId("tab-" + key).getAttribute("aria-label"), () => navigate(key), "side-option");
        b.prepend(icon(icons[key]));
        b.setAttribute("aria-current", String(current === key));
        side.append(b);
      }
    }
    side.scrollTop = y;
  }
  function overlayOff() {
    if (!wide.matches) panel = false;
    if (narrow.matches) sidebar = false;
    layout();
  }
  function openBoard(agent) {
    if (current !== "dashboard") go("dashboard");
    if (compactMode) toggleCompact();
    overlayOff();
    window.gentViews.reveal(agent);
    const card = window.gentDashboards.find(agent);
    if (!card) return;
    if (card.row.collapsed) card.toggle.click();
    card.node.scrollIntoView({ block: "start" });
    card.toggle.focus({ preventScroll: true });
  }
  function paintDock() {
    if (dock.hidden) return;
    const y = dock.scrollTop;
    dock.replaceChildren();
    if (current === "inbox" || (chat && inbox().threadOpen())) inbox().inspector(dock);
    else {
      const head = el("div", null, "card-line");
      head.append(
        el("h2", "Control Center"),
        tool("arrow-up-right", "Open full Inbox", () => navigate("inbox")),
        tool("x", "Close panel", () => {
          panel = false;
          layout();
        }),
      );
      dock.append(head);
      inbox().quickPanel(dock, tally);
      recent(dock);
    }
    dock.scrollTop = y;
  }
  function recent(container, except) {
    const rows = boardRows
      .filter((row) => row.agent !== except)
      .sort((a, b) => b.updated_at - a.updated_at)
      .slice(0, 6);
    if (!rows.length) return;
    container.append(el("h3", "Dashboard updates"));
    for (const row of rows) {
      const b = button("", () => openBoard(row.agent), "recent");
      const text = el("span", row.board.title);
      const info = compact.summary(row.board);
      text.append(el("small", [info?.value, compact.age(row)].filter(Boolean).join(" · "), "muted"));
      b.append(avatar(row.agent), text);
      if (changed.has(row.agent)) b.classList.add("has-updates");
      if (info?.series.length > 1) b.append(compact.plot(info.series));
      container.append(b);
    }
  }
  function renderCompact() {
    const wall = byId("compact-wall");
    wall.replaceChildren();
    if (!compactMode) return;
    for (const row of window.gentViews.project(boardRows)) wall.append(compact.render(row, openBoard));
  }
  function toggleCompact() {
    compactMode = !compactMode;
    body.classList.toggle("compact-mode", compactMode);
    compactButton.textContent = compactMode ? "Full view" : "Compact view";
    stackButton.hidden = compactMode;
    renderCompact();
  }
  const compactButton = button("Compact view", toggleCompact);
  const stackButton = button("", () => {
    setStack(!stack);
    save({ kind: "stack", enabled: stack });
  });
  function setStack(enabled) {
    stack = enabled;
    body.classList.toggle("stacked", stack);
    stackButton.replaceChildren(icon(stack ? "layout-grid" : "rows-3"), stack ? "Grid" : "Stack");
  }
  function boards(rows, offline) {
    stale = offline;
    if (rows) {
      boardRows = rows.filter((r) => r.agent);
      for (const row of boardRows) {
        if (seen.has(row.agent) && seen.get(row.agent) !== row.revision && current !== "dashboard")
          changed.add(row.agent);
        seen.set(row.agent, row.revision);
      }
      for (const set of [seen, changed]) for (const id of set.keys()) if (!board(id)) set.delete(id);
      stackButton.hidden = boardRows.length < 2 || compactMode;
      compactButton.hidden = !boardRows.length;
      if (!boardRows.length && compactMode) toggleCompact();
      renderCompact();
      if (current === "dashboard") drawSide();
      inbox().boardLinks();
      counts();
    }
    paintDock();
  }
  function board(agent) {
    return boardRows.find((r) => r.agent === agent);
  }
  function setup(select) {
    go = select;
    panels = window.gentPanels(save, wide, narrow);
    toolbar.prepend(sideButton);
    panelButton.append(el("span", "Control Center"));
    toolbar.append(themeButton, panelButton);
    byId("search-box").prepend(icon("search", 15));
    stackButton.append(icon("rows-3"), "Stack");
    stackButton.hidden = compactButton.hidden = true;
    byId("board-actions").append(stackButton, compactButton);
    window.gentViews.setup(save, renderCompact);
    const wall = el("div");
    wall.id = "compact-wall";
    byId("dashboard-content").before(wall);
    const status = byId("cluster-status");
    status.onclick = () => navigate("status");
    appearance.onchange = changeAppearance;
    dark.addEventListener("change", theme);
    theme();
    for (const size of [wide, narrow]) size.addEventListener("change", layout);
    window.addEventListener("keydown", (e) => {
      if (e.defaultPrevented || document.querySelector("dialog[open]") || body.classList.contains("dashboard-fullscreen")) return;
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (current !== "inbox" && !chat) navigate("inbox");
        search.focus();
        search.select();
      }
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "i") {
        e.preventDefault();
        if (!panelButton.hidden) panelButton.click();
      }
      if (e.key === "Escape" && !e.defaultPrevented && !e.target.closest("input,textarea,select")) {
        overlayOff();
      }
    });
  }
  return {
    setup,
    decorate,
    display,
    navigate,
    openChat,
    restore(page, id) {
      if (current !== page) go(page, true);
      if (page === "chats") {
        chat = id && chats.find(c => c.id === id);
        if (!chat) inbox().reset();
        display(page);
      }
    },
    paintDock,
    drawSide,
    boards,
    board,
    recent,
    title,
    overlayOff,
    openBoard,
    showPanel() {
      if (narrow.matches) sidebar = false;
      panel = true;
      layout();
    },
    chat: () => chat,
    stale: () => stale,
    filterChats(shown) {
      filteredChats = shown;
      drawShortcuts();
    },
    directory(rows) {
      chats = rows.filter((r) => r.state === "Registered").sort((a, b) => a.name.localeCompare(b.name));
      if (current === "chats") drawSide();
    },
    preferences(m) {
      if (m.error) {
        window.gentViews.failed();
        window.gentUI.notice("bridge-error", m.error, true);
        return;
      }
      if (m.resized || m.grids_saved) return;
      window.gentViews.preferences(m);
      if (m.widths) panels.restore(m.widths);
      appearance.value = m.appearance;
      theme();
      setStack(m.stack);
      if (current === "dashboard") drawSide();
    },
    status(m) {
      const b = byId("cluster-status");
      b.replaceChildren(el("span", m.node || m.state || "Nodes"), icon("activity"));
      b.title = [m.node, m.state, m.sync].filter(Boolean).join(" · ");
    },
    overview(data) {
      if (scope && scope !== data.inbox) {
        panels.restore();
        window.gentDashboards.clearGallery();
        window.gentHistory.clear();
        window.gentViews.reset();
        changed.clear();
        seen.clear();
        chats = [];
        filteredChats = [];
        chat = null;
        boards([], true);
        display(current);
        window.gentUI.request("center").catch(() => {});
        window.gentDashboards.refresh();
      }
      scope = data.inbox;
      tally = data;
      chatList = undefined;
      drawShortcuts();
      counts();
      if (current === "inbox" || current === "chats") drawSide();
      paintDock();
    },
  };
})();
