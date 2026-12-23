// Fullscreen gallery preferences come from the supervisor. The current page
// and the number of columns that fit belong to this particular window.
window.gentDashboardGrid = (list, report) => {
  const {el, button, request} = window.gentUI;
  const bay = list.parentElement;
  const views = window.gentViews;
  const detached = document.body.classList.contains("grid-window");
  let windowSize;
  const controls = el("div", null, "board-grid-controls");
  const label = el("label", "Grid");
  const size = el("select");
  size.id = label.htmlFor = "dashboard-grid-size";
  size.setAttribute("aria-label", "Fullscreen grid size (columns × rows)");
  size.title = "Columns × rows. N adds rows as needed.";
  let columns = 2, rows = 0, page = 0;

  function optionGroup(name, sizes) {
    const group = el("optgroup");
    group.label = name;
    for (const [across, down] of sizes) {
      const option = el("option", across + " × " + (down || "N"));
      option.value = across + "x" + down;
      group.append(option);
    }
    size.append(group);
  }
  optionGroup("Continuous rows", [[2,0], [3,0], [1,0], [4,0]]);
  optionGroup("Paged grids", [[2,2], [2,3], [3,2], [3,3]]);
  size.addEventListener("change", () => {
    const [nextColumns, nextRows] = size.value.split("x").map(Number);
    size.value = columns + "x" + rows;
    if (views?.custom()) return views.resize({columns:nextColumns, rows:nextRows});
    if (detached) {
      windowSize = {columns: nextColumns, rows: nextRows};
      columns = nextColumns;
      rows = nextRows;
      page = 0;
      update();
      return;
    }
    request("dashboard_grid", {columns:nextColumns, rows:nextRows})
      .catch(() => report("Could not save the fullscreen grid.", true));
  });
  const pager = el("div", null, "board-grid-pager");
  const indicator = el("span");
  indicator.setAttribute("role", "status");
  function pageButton(text, name, delta) {
    const control = button(text, () => {
      page += delta;
      bay.scrollTop = 0;
      layout();
      if (control.disabled) (delta > 0 ? previous : next).focus({preventScroll:true});
    });
    control.title = name;
    control.setAttribute("aria-label", name);
    return control;
  }
  const previous = pageButton("‹", "Previous dashboard page", -1);
  const next = pageButton("›", "Next dashboard page", 1);
  pager.append(previous, indicator, next);
  controls.append(label, size, pager);
  const fullscreen = document.getElementById("dashboard-fullscreen");
  if (fullscreen?.closest(".toolbar, .tray-bar, .popout-bar")) fullscreen.before(controls);
  else bay.after(controls);
  list.classList.add("board-grid-gallery");

  function widthControl(card) {
    const select = el("select", null, "board-grid-span");
    for (let span = 1; span <= 4; span++) {
      const option = el("option", span + (span === 1 ? " col" : " cols"));
      option.value = String(span);
      select.append(option);
    }
    select.addEventListener("change", () => {
      const span = Number(select.value);
      select.value = card.node.dataset.gridSpan;
      if (views?.custom()) return views.resize(span, card.row.agent);
      request("dashboard_grid_span", {agent:card.row.agent, span})
        .catch(() => report("Could not save the dashboard width.", true));
    });
    return select;
  }

  function updateCard(card) {
    const span = card.row.grid_span;
    card.node.dataset.gridSpan = Number.isInteger(span) && span >= 1 && span <= 4 ? span : 1;
    card.width.value = card.node.dataset.gridSpan;
    const name = "Preferred width of " + card.row.board.title + " in columns";
    card.width.setAttribute("aria-label", name);
    card.width.title = name;
  }

  function layout(followAgent) {
    const active = document.body.classList.contains("dashboard-fullscreen");
    const cards = Array.from(list.children);
    controls.hidden = !active || !cards.some(node => node.dataset.agent);
    const gap = parseFloat(getComputedStyle(list).columnGap) || 0;
    const minWidth = 18 * parseFloat(getComputedStyle(document.documentElement).fontSize);
    const fit = Math.max(1, Math.floor((list.clientWidth + gap) / (minWidth + gap)));
    const tracks = controls.hidden && !detached && !views?.custom() ? 1 : Math.min(columns, fit);
    list.style.setProperty("--board-columns", tracks);

    // Match the grid's row-major auto-placement. A wide card that cannot fit
    // starts a new row, even when the previous row has an empty cell.
    let used = 0, row = 0;
    const pages = cards.map(node => {
      const span = Math.min(tracks, Number(node.dataset.gridSpan) || 1);
      node.style.setProperty("--board-span", span);
      if (used + span > tracks) { used = 0; row++; }
      used += span;
      const index = active && rows ? Math.floor(row / rows) : 0;
      if (followAgent && node.dataset.agent === followAgent) page = index;
      return index;
    });
    const last = pages.at(-1) || 0;
    page = Math.max(0, Math.min(page, last));
    cards.forEach((node, index) => { node.hidden = pages[index] !== page; });
    pager.hidden = last === 0;
    previous.disabled = page === 0;
    next.disabled = page === last;
    const status = "Page " + (page + 1) + " of " + (last + 1);
    if (indicator.textContent !== status) indicator.textContent = status;
  }

  function update(reply, followAgent) {
    if (reply && Array.isArray(reply.rows)) {
      const nextColumns = windowSize?.columns ?? reply.grid_columns ?? 2;
      const nextRows = windowSize?.rows ?? reply.grid_rows ?? 0;
      if (nextColumns !== columns || nextRows !== rows) {
        page = 0;
        bay.scrollTop = 0;
      } else {
        followAgent ??= document.activeElement?.closest(".board-card")?.dataset.agent;
      }
      columns = nextColumns;
      rows = nextRows;
    }
    const value = columns + "x" + rows;
    size.value = value;
    // Keep a saved layout selectable when another client set a different size.
    if (size.selectedIndex < 0) size.add(new Option(columns + " × " + (rows || "N"), value, false, true));
    layout(followAgent);
  }
  let lastWidth;
  new ResizeObserver(() => {
    if (lastWidth === list.clientWidth) return;
    lastWidth = list.clientWidth;
    layout(document.activeElement?.closest(".board-card")?.dataset.agent);
  }).observe(list);
  new MutationObserver(() => layout()).observe(document.body, {attributes:true, attributeFilter:["class"]});
  update();
  return {widthControl, updateCard, update};
};
