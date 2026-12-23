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
    boardRows = [],
    scope,
    tally = {},
    stale = false;
  let sidebar,
    panel,
    compactMode = false,
    stack = false;
  const pinned = new Set(),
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
    const showSide = sidebar ?? (!narrow.matches && ["dashboard", "chats", "inbox"].includes(current));
    const showDock = panel ?? (wide.matches && (current === "inbox" || current === "dashboard"));
    byId("sidebar").hidden = !showSide;
    dock.hidden = !showDock;
    sideButton.setAttribute("aria-pressed", String(showSide));
    panelButton.setAttribute("aria-pressed", String(showDock));
    byId("search-box").hidden = !feed;
    panelButton.lastElementChild.hidden = current === "inbox" || current === "dashboard";
    if (showDock) paintDock();
  }
  function decorate(id, tab, title) {
    tab.setAttribute("aria-label", title);
    tab.title = title;
    tab.replaceChildren(icon(icons[id], 21), el("span", title, "tab-name"));
  }
  function counts() {
    for (const [id, n] of [
      ["inbox", tally.pending || tally.unread],
      ["dashboard", changed.size],
    ]) {
      const tab = byId("tab-" + id);
      tab.querySelector(".badge")?.remove();
      tab.append(badge(n));
      tab.title = tab.getAttribute("aria-label") + (n ? " (" + n + ")" : "");
    }
  }
  function navigate(id) {
    if (id === "chats" && chat) {
      inbox().reset();
      chat = null;
    }
    if (current === id) {
      if (id === "chats") display(id);
      if (id === "inbox") inbox().home();
    } else go(id);
  }
  function openChat(item) {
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
  function drawSide() {
    const y = side.scrollTop;
    side.replaceChildren();
    title(chat?.name);
    if (current === "inbox") inbox().navigation(side, tally);
    else if (current === "chats") {
      side.append(
        button("Directory", () => navigate("chats"), "side-option"),
        el("h4", "Registered chats"),
      );
      for (const item of chats) {
        const b = button("", () => openChat(item), "side-option");
        b.title = [item.name, item.node, item.provider, item.id].join(" · ");
        b.setAttribute("aria-current", String(item.id === chat?.id));
        b.append(icon("message-square"), el("span", item.name), badge(tally.chats?.[item.id]));
        side.append(b);
      }
    } else if (current === "dashboard") {
      for (const pin of [true, false]) {
        const items = boardRows.filter((b) => pinned.has(b.agent) === pin);
        if (items.length) side.append(el("h4", pin ? "Pinned dashboards" : "Dashboards"));
        for (const row of items) {
          const line = el("div", null, "side-line");
          const b = button("", () => openBoard(row.agent), "side-option");
          b.title = row.board.title + " · " + row.chat;
          b.setAttribute("aria-label", "Go to " + b.title);
          b.append(avatar(row.agent), el("span", row.board.title));
          line.append(
            b,
            tool(pin ? "pin-off" : "pin", (pin ? "Unpin " : "Pin ") + row.board.title, () => {
              if (pin) pinned.delete(row.agent);
              else pinned.add(row.agent);
              save({ kind: "pin", agent: row.agent, enabled: !pin });
              drawSide();
            }),
          );
          side.append(line);
        }
      }
      if (!boardRows.length) side.append(el("p", "No visible dashboards.", "muted"));
    } else {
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
        el("h2", current === "dashboard" ? "Inbox" : "Control Center"),
        tool("arrow-up-right", "Open full Inbox", () => navigate("inbox")),
        tool("x", "Close panel", () => {
          panel = false;
          layout();
        }),
      );
      dock.append(head);
      inbox().quickPanel(dock, tally);
      if (current !== "dashboard") recent(dock);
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
      if (changed.has(row.agent)) b.append(el("i", null, "red-dot"));
      if (info?.series.length > 1) b.append(compact.plot(info.series));
      container.append(b);
    }
  }
  function renderCompact() {
    const wall = byId("compact-wall");
    wall.replaceChildren();
    if (!compactMode) return;
    for (const row of boardRows) wall.append(compact.render(row, openBoard));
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
    toolbar.prepend(sideButton);
    panelButton.append(el("span", "Control Center"));
    toolbar.append(themeButton, panelButton);
    byId("search-box").prepend(icon("search", 15));
    stackButton.append(icon("rows-3"), "Stack");
    stackButton.hidden = compactButton.hidden = true;
    byId("board-heading").lastElementChild.append(stackButton, compactButton);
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
      if (byId("dialog").open || body.classList.contains("dashboard-fullscreen")) return;
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (current !== "inbox" && !chat) navigate("inbox");
        search.focus();
        search.select();
      }
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "i") {
        e.preventDefault();
        panelButton.click();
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
    page: () => current,
    stale: () => stale,
    directory(rows) {
      chats = rows.filter((r) => r.state === "Registered");
      if (current === "chats") drawSide();
    },
    preferences(m) {
      if (m.error) {
        window.gentUI.notice("bridge-error", m.error, true);
        return;
      }
      appearance.value = m.appearance;
      theme();
      setStack(m.stack);
      pinned.clear();
      for (const id of m.pins) pinned.add(id);
      if (current === "dashboard") drawSide();
    },
    status(m) {
      const b = byId("cluster-status");
      b.replaceChildren(el("span", m.node || m.state || "Nodes"), icon("activity"));
      b.title = [m.node, m.state, m.sync].filter(Boolean).join(" · ");
    },
    overview(data) {
      if (scope && scope !== data.inbox) {
        pinned.clear();
        changed.clear();
        seen.clear();
        chats = [];
        chat = null;
        boards([], true);
        display(current);
        window.gentUI.request("center").catch(() => {});
        window.gentDashboards.refresh();
      }
      scope = data.inbox;
      tally = data;
      counts();
      if (current === "inbox" || current === "chats") drawSide();
      paintDock();
    },
  };
})();
