// Named grids retain publisher IDs in user order. Search results are transient.
window.gentViews = (() => {
  const { el, button, byId, notice } = window.gentUI;
  const { icon, tool } = window.gentIcons;
  const tabs = byId("grid-tabs"), input = byId("board-query"), list = byId("board-suggestions");
  const displays = byId("display-choice"), dialog = byId("grid-dialog"), name = byId("grid-name");
  const pinned = new Set(), selected = new Set();
  let grids = [], active, rows = [], focusIndex = -1, editing, save, compact, scope;
  const custom = () => grids.find(g => g.id === active);
  const query = () => input.value.trim().toLowerCase();
  const matches = row => (row.board.title + " " + row.chat).toLowerCase().includes(query());
  const display = () => displays.value ? Number(displays.value) : null;

  function project(source) {
    const grid = custom();
    if (grid) {
      const available = new Map(source.map(row => [row.agent, row]));
      return grid.agents.filter(id => available.has(id)).map(id =>
        ({ ...available.get(id), collapsed: false, grid_span: grid.spans[id] || 1 }));
    }
    return source.filter(row => (!active || pinned.has(row.agent)) &&
      (!selected.size || selected.has(row.agent)) && matches(row));
  }

  function closeList() {
    list.hidden = true;
    input.setAttribute("aria-expanded", "false");
    input.removeAttribute("aria-activedescendant");
    focusIndex = -1;
  }

  function suggestions() {
    const grid = custom();
    const options = rows.filter(row => matches(row) && (active !== "pinned" || pinned.has(row.agent)));
    list.replaceChildren();
    const ids = grid ? new Set(grid.agents) : selected;
    for (const row of options) {
      const id = row.agent;
      const item = el("div", null, "board-suggestion");
      item.id = "suggest-" + id;
      item.setAttribute("role", "option");
      item.setAttribute("aria-selected", String(ids.has(id)));
      const title = el("span");
      title.append(el("strong", row.board.title), el("small", row.chat));
      item.append(icon(ids.has(id) ? "check" : "plus", 16), title);
      item.onclick = () => {
        if (grid) {
          if (ids.has(id)) remove(id);
          else if (grid.agents.length >= 128) return notice("bridge-error", "A grid can hold 128 dashboards.", true);
          else { grid.agents.push(id); persist(); }
        } else if (selected.has(id)) selected.delete(id);
        else selected.add(id);
        input.value = "";
        input.focus();
        redraw();
        suggestions();
      };
      list.append(item);
    }
    if (!options.length) list.append(el("p", "No matching dashboards", "muted"));
    list.hidden = false;
    input.setAttribute("aria-expanded", "true");
    highlight(-1);
  }

  function highlight(index) {
    const items = list.querySelectorAll('[role="option"]');
    list.querySelector(".highlight")?.classList.remove("highlight");
    focusIndex = index;
    const item = items[index];
    if (!item) return input.removeAttribute("aria-activedescendant");
    item.classList.add("highlight");
    input.setAttribute("aria-activedescendant", item.id);
    item.scrollIntoView({ block: "nearest" });
  }

  function select(id) {
    active = id;
    selected.clear();
    input.value = "";
    closeList();
    redraw();
    tabs.querySelector('[aria-pressed="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  function paint() {
    const grid = custom();
    document.body.classList.toggle("named-grid", !!grid);
    const entries = [[undefined, "All"]];
    if (pinned.size) entries.push(["pinned", "Pinned"]);
    for (const g of grids) entries.push([g.id, g.name]);
    const currentFocus = tabs.contains(document.activeElement);
    const position = tabs.scrollLeft;
    tabs.replaceChildren(...entries.map(([id, title]) => {
      const target = grids.find(g => g.id === id);
      const create = () => button("", () => {
        if (id !== active || selected.size || input.value) window.gentHistory.record();
        select(id);
      });
      const b = target ? window.gentMenu.trigger(target, create) : create();
      if (id) b.append(icon(id === "pinned" ? "pin" : "layout-grid", 14));
      b.append(el("span", title));
      b.title = title;
      b.setAttribute("aria-pressed", String(id === active));
      if (target) window.gentMenu.bind(b, () => [
        {title: "Edit grid…", run: () => edit(target)},
        {title: "Delete grid…", destructive: true, run: () =>
          window.gentUI.present("Delete “" + target.name + "”?", [], "Delete grid",
            () => deleteGrid(target), ["Only this grid will be removed. Your dashboards stay available."], true)},
      ]);
      return b;
    }));
    tabs.scrollLeft = position;
    if (currentFocus) tabs.querySelector('[aria-pressed="true"]')?.focus({ preventScroll: true });
    byId("grid-edit").hidden = !grid;
    byId("view-windows").hidden = !grid || !grid.agents.length;
    byId("grid-add").disabled = !scope || grids.length >= 64;
    input.placeholder = grid ? "Add dashboards to " + grid.name : "Search dashboards";
    const chips = byId("filter-chips");
    chips.replaceChildren();
    for (const id of selected) {
      const row = rows.find(r => r.agent === id);
      const b = button("", () => { selected.delete(id); redraw(); });
      b.append(el("span", row?.board.title || "Unavailable"), icon("x", 13));
      chips.append(b);
    }
    const count = project(rows).length;
    const missing = grid ? grid.agents.length - count : 0;
    const empty = byId("grid-empty");
    empty.textContent = grid && !grid.agents.length ? "Search above to add the first dashboard." :
      missing ? missing + " unavailable. Edit this grid to remove missing dashboards." :
      !count && (active || query() || selected.size) ? "No matching dashboards." : "";
    empty.hidden = !empty.textContent;
    if (!list.hidden) suggestions();
  }

  function redraw() {
    paint();
    window.gentDashboards.refilter();
    compact();
  }

  function persist() {
    save({ kind: "grids", scope, grids });
  }

  function remove(agent) {
    const grid = custom();
    grid.agents = grid.agents.filter(id => id !== agent);
    delete grid.spans[agent];
    persist();
    redraw();
  }

  function deleteGrid(target) {
    if (!scope || !grids.includes(target))
      return notice("bridge-error", "Grids changed. Review the grid again before deleting.", true);
    grids = grids.filter(g => g !== target);
    persist();
    if (active === target.id) select(undefined);
    else redraw();
  }

  function edit(grid) {
    editing = grid;
    const create = !grid;
    name.setCustomValidity("");
    name.value = grid?.name || "";
    byId("grid-title").textContent = create ? "New dashboard grid" : "Edit grid";
    byId("grid-save").textContent = create ? "Create grid" : "Save changes";
    byId("grid-delete").hidden = create;
    byId("grid-delete").textContent = "Delete grid";
    const hint = byId("grid-hint");
    hint.textContent = create ? creationSet().length ? "Start with the filtered dashboards." :
      "Use search to add dashboards after creating this grid." : "Drag dashboards to reorder them in this grid.";
    byId("remove-missing")?.remove();
    if (grid?.agents.some(id => !rows.some(r => r.agent === id))) {
      const label = el("label"), check = el("input");
      label.id = "remove-missing";
      check.type = "checkbox";
      label.append(check, " Remove unavailable dashboards");
      hint.after(label);
    }
    dialog.showModal();
    name.focus();
    name.select();
  }

  function creationSet() {
    return !custom() && (query() || selected.size || active === "pinned") ? project(rows).map(r => r.agent) : [];
  }

  function submit(e) {
    e.preventDefault();
    const title = name.value.trim();
    const agents = creationSet();
    if (!title || ["all","pinned"].includes(title.toLowerCase()) ||
        grids.some(g => g !== editing && g.name.toLowerCase() === title.toLowerCase()))
      name.setCustomValidity("Choose a unique grid name.");
    else if (!editing && agents.length > 128) name.setCustomValidity("Narrow your selection to 128 dashboards.");
    if (!name.reportValidity()) return;
    const grid = editing || { id: crypto.randomUUID(), agents, size: { columns: 2, rows: 0 }, spans: {} };
    if (!editing) grids.push(grid);
    grid.name = title;
    if (byId("remove-missing")?.querySelector("input").checked) {
      grid.agents = grid.agents.filter(id => rows.some(r => r.agent === id));
      for (const id of Object.keys(grid.spans)) if (!grid.agents.includes(id)) delete grid.spans[id];
    }
    persist();
    dialog.close();
    select(grid.id);
    if (!grid.agents.length) input.focus();
  }

  async function loadDisplays() {
    if (!window.gent?.displays) return;
    const names = await window.gent.displays().catch(() => []);
    const previous = displays.value;
    displays.replaceChildren(new Option("Default display", ""));
    names.forEach((title, i) => displays.add(new Option(title, String(i))));
    if (names[previous] && names.length > 1) displays.value = previous;
    displays.hidden = names.length < 2;
  }

  function setup(store, renderCompact) {
    save = store;
    compact = renderCompact;
    byId("grid-add").disabled = true;
    byId("grid-add").append(icon("plus", 17));
    byId("grid-add").onclick = () => edit(null);
    byId("grid-edit").onclick = () => edit(custom());
    byId("grid-cancel").onclick = () => dialog.close();
    byId("grid-form").onsubmit = submit;
    name.oninput = () => name.setCustomValidity("");
    byId("grid-delete").onclick = e => {
      if (e.currentTarget.textContent !== "Confirm delete") {
        e.currentTarget.textContent = "Confirm delete";
        byId("grid-hint").textContent = "Only this grid will be removed. Your dashboards stay available.";
        return;
      }
      dialog.close();
      deleteGrid(editing);
    };
    for (const full of [false, true]) {
      const b = tool(full ? "monitor" : "arrow-up-right", full ? "Fullscreen grid" : "Open grid in new window", () =>
        window.gent.openView(active, true, full, display()).catch(() => notice("bridge-error", "Could not open grid.", true)));
      b.disabled = !window.gent?.openView;
      byId("view-windows").append(b);
    }
    loadDisplays();
    window.addEventListener("focus", loadDisplays);
    input.before(icon("search", 15));
    input.oninput = () => { if (!custom()) redraw(); if (list.hidden || custom()) suggestions(); };
    input.onfocus = input.onclick = suggestions;
    input.onblur = closeList;
    list.onmousedown = e => e.preventDefault();
    input.onkeydown = e => {
      const total = list.querySelectorAll('[role="option"]').length;
      if (e.key === "Escape") {
        if (list.hidden && !query()) return;
        input.value = "";
        closeList();
        redraw();
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        if (list.hidden) suggestions();
        const count = list.querySelectorAll('[role="option"]').length;
        if (count) highlight(e.key === "ArrowDown" ? (focusIndex + 1) % count : (focusIndex < 1 ? count : focusIndex) - 1);
      } else if (e.key === "Enter" && !list.hidden && total) {
        list.querySelectorAll('[role="option"]')[Math.max(0, focusIndex)].click();
      } else return;
      e.preventDefault();
    };
  }

  return {
    setup, project, display, custom,
    snapshot: () => ({active, selected:[...selected], query:input.value}),
    restore(state) {
      active = state.active;
      if (active === "pinned" ? !pinned.size : !custom()) active = undefined;
      selected.clear();
      for (const id of state.selected) selected.add(id);
      input.value = state.query;
      closeList();
      redraw();
    },
    preferences(m) {
      if (m.grids) {
        scope = m.grid_scope;
        grids = m.grids;
        if (active && active !== "pinned" && !custom()) active = undefined;
      }
      pinned.clear();
      for (const id of m.pins) pinned.add(id);
      if (active === "pinned" && !pinned.size) active = undefined;
      redraw();
    },
    failed() {
      if (!scope) return;
      scope = undefined;
      window.gentUI.request("center").catch(() => {});
    },
    reset() {
      dialog.close();
      scope = undefined;
      rows = [];
      grids = [];
      pinned.clear();
      select(undefined);
    },
    update(source) {
      rows = source.filter(row => row.agent);
      paint();
    },
    reveal(agent) {
      if (!project(rows).some(r => r.agent === agent)) select(undefined);
    },
    pin(id) {
      const enabled = !pinned.has(id);
      if (enabled) pinned.add(id);
      else pinned.delete(id);
      save({ kind: "pin", agent: id, enabled });
      if (!enabled && !pinned.size && active === "pinned") active = undefined;
      redraw();
    },
    pinned: id => pinned.has(id),
    remove,
    move(id, before) {
      const grid = custom();
      const agents = grid.agents.filter(agent => agent !== id);
      const index = agents.indexOf(before);
      agents.splice(index < 0 ? agents.length : index, 0, id);
      grid.agents = agents;
      persist();
      redraw();
    },
    resize(size, agent) {
      if (agent) custom().spans[agent] = size;
      else custom().size = size;
      persist();
      redraw();
    },
  };
})();
