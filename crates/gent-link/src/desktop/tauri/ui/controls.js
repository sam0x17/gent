window.gentUI = (() => {
  const {byId,el,notice,readNotice,request,button} = window.gentUI;
  const dialog = byId("dialog"), body = byId("dialog-body"), footer = byId("dialog-buttons");
  let cancelReview = null;
  function abandonReview() {
    const cancel = cancelReview;
    cancelReview = null;
    if (cancel) cancel();
  }
  function closeDialog() {
    abandonReview();
    if (dialog.open) dialog.close();
    delete dialog.dataset.page;
  }
  dialog.addEventListener("close", () => {
    if (dialog.open) return;
    abandonReview();
    body.replaceChildren();
    footer.replaceChildren();
    byId("dialog-form").onsubmit = null;
  });
  function present(title, fields, submitLabel, onSubmit, paragraphs = [], focusCancel = false) {
    closeDialog();
    byId("dialog-title").textContent = title;
    body.replaceChildren();
    for (const line of paragraphs.filter(Boolean)) body.append(el("p", line, "lines"));
    const inputs = new Map();
    for (const field of fields) {
      const label = el("label", field.title, "field");
      const input = el(field.choices ? "select" : "input");
      if (field.choices) {
        for (const [value, text] of field.choices) input.append(new Option(text, value));
      } else {
        input.type = field.secret ? "password" : "text";
        input.autocomplete = "off";
        input.spellcheck = false;
      }
      if (field.value != null) input.value = field.value;
      input.required = true;
      label.append(input); body.append(label);
      inputs.set(field.key, input);
    }
    const cancel = button("Cancel", closeDialog), submit = el("button", submitLabel, "primary");
    submit.type = "submit";
    const enable = () => { submit.disabled = [...inputs.values()].some(input => !input.value.trim()); };
    inputs.forEach(input => input.addEventListener("input", enable));
    enable();
    footer.replaceChildren(cancel, submit);
    byId("dialog-form").onsubmit = event => {
      event.preventDefault();
      if (submit.disabled) return;
      const values = Object.fromEntries([...inputs].map(([key, input]) => [key, input.value.trim()]));
      closeDialog();
      onSubmit(values);
    };
    dialog.showModal();
    (focusCancel ? cancel : inputs.values().next().value || cancel).focus();
  }
  function privateCode(title, code) {
    closeDialog();
    byId("dialog-title").textContent = title;
    const label = el("label", "Private invitation code", "field"), input = el("input");
    input.readOnly = true; input.value = code; input.autocomplete = "off";
    label.append(input);
    body.replaceChildren(el("p", "Enter this code on the new node within 15 minutes."), label);
    footer.replaceChildren(button("Done", closeDialog));
    byId("dialog-form").onsubmit = event => event.preventDefault();
    dialog.showModal(); input.focus(); input.select();
  }
  let managing = null;
  function manageButton(title, run, style) {
    const control = button(title, event => { if (!managing) run(event); }, style);
    control.dataset.manage = "";
    control.setAttribute("aria-disabled",String(!!managing));
    return control;
  }
  function updateActions() {
    for (const control of document.querySelectorAll("button[data-manage]")) control.setAttribute("aria-disabled",String(!!managing));
  }
  function named(row) {
    return row.name && row.name !== row.id ? row.name + " (" + row.id + ")" : row.id;
  }
  function showOperation(subject, message, running, error = false) {
    const panel = byId("nodes-operation"), status = byId("nodes-operation-status");
    panel.hidden = false;
    byId("nodes-progress").hidden = !running;
    status.classList.toggle("error", error);
    const text = subject + "\n" + message;
    if (status.textContent !== text) status.textContent = text;
  }
  function operationProgress(reply) {
    if (managing?.page !== reply.page || !managing.subject || typeof reply.progress !== "string" || !reply.progress.trim()) return;
    if (managing.action.kind === "decide_suspension" && !managing.action.suspend) return;
    showOperation(managing.subject, reply.progress, true);
  }
  function sendAction(page, action, subject, initial, reviewText) {
    if (managing) return;
    const pending = {page, action, subject, reviewText};
    managing = pending; updateActions();
    if (subject) {
      notice(page + "-notice", "");
      showOperation(subject, initial, true);
    } else {
      if (page === "nodes") byId("nodes-operation").hidden = true;
      notice(page + "-notice", action.kind === "sign_in" ? "Waiting for sign-in in your browser…" : "Working…");
    }
    request("manage", {action}).catch(() => {
      if (managing !== pending) return;
      const error = subject && action.kind !== "preview_web_move"
        ? "Gent could not confirm the result. Refresh Nodes to check." : "Request could not be sent.";
      completed({page, error}, false);
    });
  }
  function openAction(page, spec, row) {
    if (spec.kind==="inbox_activity") { window.gentCenter.openChat(row); return; }
    if (spec.kind==="inbox_settings") { window.gentInbox.configure(row.id); return; }
    if (managing || (spec.row && !row?.actions.includes(spec.kind))) return;
    const action = {...spec.values, kind:spec.kind};
    if (row) action.id = row.id;
    if (spec.kind === "rename_chat") action.expected_generation = row.generation;
    if (["suspend_node","resume_node","preview_web_move"].includes(spec.kind)) action.at_revision = row.revision;
    if (spec.kind === "preview_web_move") {
      sendAction(page, action, "Web connector " + named(row), "Loading eligible destinations and member chats…");
      return;
    }
    const run = values => {
      if (spec.kind === "suspend_node") {
        sendAction(page, action, "Node " + named(row), "Checking hosted web connectors before suspension…");
      } else if (spec.kind === "resume_node") {
        sendAction(page, action, "Node " + named(row), "Requesting that the cluster lift the suspension…");
      } else {
        sendAction(page, {...action,...values});
      }
    };
    const fields = (spec.fields || []).map(field => ({
      ...field, value:field.key === "role" && row ? (row.role === "Admin" ? "admin" : "member") : row?.[field.key]
    }));
    if (!fields.length && !spec.confirm) { run({}); return; }
    const title = spec.title.replace(/…$/, "");
    present(title, fields, spec.submit || title, run,
      [row && [row.name, row.node, row.id].filter(Boolean).join("\n"), spec.confirm || spec.hint], !!spec.confirm);
    dialog.dataset.page = page;
  }
  const bars = new Map();
  function setActions(page, specs = []) {
    const key = JSON.stringify(specs);
    if (bars.get(page) === key) return;
    bars.set(page,key);
    byId(page + "-actions").replaceChildren(...specs.map(spec =>
      manageButton(spec.title, () => openAction(page,spec))));
  }
  function recoveryDialog(reply, visible, selectedSubject) {
    const subject = reply.review_target_name
      ? "Node " + named({name:reply.review_target_name, id:reply.review_target}) : selectedSubject;
    const decide = suspend => sendAction("nodes", {kind:"decide_suspension", review_id:reply.review_id, suspend},
      subject, suspend ? "Applying the suspension…" : "Closing the suspension review…", reply.review_text);
    if (!visible) { decide(false); return; }
    closeDialog();
    byId("dialog-title").textContent = "Suspend this node anyway?";
    body.replaceChildren(el("p", subject, "lines"), el("p", reply.review_text, "lines"));
    const no = button("No, keep node active", closeDialog);
    const yes = button("Yes, suspend node", () => {
      cancelReview = null;
      closeDialog();
      decide(true);
    });
    footer.replaceChildren(no, yes);
    byId("dialog-form").onsubmit = event => event.preventDefault();
    cancelReview = () => decide(false);
    dialog.dataset.page = "nodes";
    dialog.showModal(); no.focus();
  }
  function moveDialog(preview, pending, visible) {
    if (!visible) { showOperation(pending.subject, "Move cancelled.", false); return; }
    if (!preview.review_id || preview.connector?.id !== pending.action.id || !preview.host?.id ||
        !Array.isArray(preview.destinations) || !Array.isArray(preview.chats)) {
      showOperation(pending.subject, "Could not verify the move preview. Refresh Nodes and try again.", false, true);
      return;
    }
    const subject = "Web connector " + named(preview.connector);
    closeDialog();
    byId("dialog-title").textContent = "Move web connector";
    const field = el("label", "Destination", "field"), select = el("select");
    select.id = "move-destination";
    select.append(new Option("Select a destination", ""));
    const destinations = new Map();
    for (const node of preview.destinations) {
      if (!node.id || node.id === preview.host.id || node.id === preview.connector.id || destinations.has(node.id)) continue;
      destinations.set(node.id, node);
      select.append(new Option(named(node), node.id));
    }
    select.disabled = !destinations.size;
    field.append(select);
    body.replaceChildren(el("p", subject, "lines"), el("p", "Current host · " + named(preview.host), "lines"), field);
    if (!destinations.size) body.append(el("p", "No other active native node with configuration authority is available."));
    const chats = el("ul");
    chats.id = "move-chats";
    for (const chat of preview.chats) chats.append(el("li", named(chat)));
    body.append(el("p", chats.childElementCount ? "Chats moving with this connector" : "This connector has no member chats."), chats);
    const dismiss = button("Cancel", closeDialog), submit = el("button", "Move", "primary");
    submit.type = "submit"; submit.disabled = true;
    select.onchange = () => { submit.disabled = !destinations.has(select.value); };
    footer.replaceChildren(dismiss, submit);
    byId("dialog-form").onsubmit = event => {
      event.preventDefault();
      const dest = destinations.get(select.value);
      if (!dialog.open || !dest || managing) return;
      cancelReview = null;
      closeDialog();
      sendAction("nodes", {kind:"move_web", review_id:preview.review_id, destination:dest.id},
        subject + "\nDestination · " + named(dest), "Checking the connector and starting the move…");
    };
    cancelReview = () => showOperation(subject, "Move cancelled.", false);
    dialog.dataset.page = "nodes";
    dialog.showModal(); (select.disabled ? dismiss : select).focus();
  }
  function completed(reply, canReview) {
    const pending = managing?.page === reply.page ? managing : null;
    if (pending) managing = null;
    updateActions();
    if (pending?.subject) {
      let message = reply.error || reply.notice;
      if (reply.move_preview && !reply.error) message = "Review the connector move.";
      if (reply.review_id && !message) message = "Suspension is waiting for your decision.";
      if (pending.reviewText && (reply.error || !pending.action.suspend) && !message?.includes(pending.reviewText)) {
        message = (message || "Outcome unknown. Refresh Nodes to check.") + "\n\nHandoff details at review\n" + pending.reviewText;
      }
      showOperation(pending.subject, message || "Outcome unknown. Refresh Nodes to check.", false, !!reply.error);
      if (reply.move_preview && !reply.error && pending.action.kind === "preview_web_move") {
        moveDialog(reply.move_preview, pending, canReview);
      } else if (reply.review_id && !reply.error && pending.action.kind === "suspend_node") {
        if (reply.review_target === pending.action.id) recoveryDialog(reply, canReview, pending.subject);
        else showOperation(pending.subject, "The recovery review identified a different node. Refresh Nodes and review again.", false, true);
      }
    } else {
      notice(reply.page + "-notice", reply.error || reply.notice, !!reply.error);
    }
    if (reply.queued_rename) byId(reply.page + "-notice").dataset.queuedRename = "true";
    if (reply.queued_unregister) byId(reply.page + "-notice").dataset.queuedUnregister = reply.queued_unregister;
    if (reply.private_code) privateCode(reply.notice || "Node invitation", reply.private_code);
  }
  function external(label, url) {
    if (!url) return document.createTextNode(label);
    const a = el("a", label);
    a.href = url;
    a.addEventListener("click", event => {
      event.preventDefault();
      window.gent.open(url).catch(() => notice("bridge-error", "Could not open the link.", true));
    });
    return a;
  }
  let menu = null, opener = null, contextPoint = null;
  function closeMenu(restore = false) {
    if (!menu) return;
    const trigger = opener;
    menu.remove(); menu = null; opener = null; contextPoint = null;
    trigger.setAttribute("aria-expanded","false");
    trigger.removeAttribute("aria-controls");
    if (restore) trigger.focus({preventScroll:true});
  }
  function positionMenu() {
    if (!menu) return;
    const anchor = contextPoint?.cell || opener;
    const rect = anchor.getBoundingClientRect();
    let left = Math.max(rect.left,0), right = Math.min(rect.right,innerWidth);
    let top = Math.max(rect.top,0), bottom = Math.min(rect.bottom,innerHeight);
    for (const frame of [opener.closest(".table-wrap"), opener.closest(".page")]) {
      const bounds = frame.getBoundingClientRect();
      left = Math.max(left,bounds.left+frame.clientLeft);
      right = Math.min(right,bounds.left+frame.clientLeft+frame.clientWidth);
      top = Math.max(top,bounds.top+frame.clientTop);
      bottom = Math.min(bottom,bounds.top+frame.clientTop+frame.clientHeight);
    }
    if (right <= left || bottom <= top) { closeMenu(!contextPoint); return; }
    if (contextPoint) {
      const x = Math.max(left,Math.min(rect.left+contextPoint.x,right));
      const y = Math.max(top,Math.min(rect.top+contextPoint.y,bottom));
      menu.style.left = Math.max(4,Math.min(x,innerWidth-menu.offsetWidth-4)) + "px";
      menu.style.top = Math.max(4,y+menu.offsetHeight+4 <= innerHeight ? y : y-menu.offsetHeight) + "px";
      return;
    }
    menu.style.left = Math.max(4, Math.min(innerWidth-menu.offsetWidth-4,right-menu.offsetWidth)) + "px";
    menu.style.top = (bottom+menu.offsetHeight+4 <= innerHeight ? bottom+2 : Math.max(4,top-menu.offsetHeight-2)) + "px";
  }
  function showMenu(trigger, specs, page, row, last = false, point = null) {
    if (managing) return;
    if (trigger === opener && !point) { closeMenu(true); return; }
    closeMenu();
    opener = trigger;
    contextPoint = point;
    menu = el("div",null,"directory-menu");
    menu.id = "directory-menu";
    menu.setAttribute("role","menu"); menu.setAttribute("aria-label",trigger.getAttribute("aria-label"));
    for (const spec of specs) {
      const item = button(spec.title, () => { closeMenu(true); openAction(page,spec,row); });
      item.setAttribute("role","menuitem"); item.tabIndex = -1;
      menu.append(item);
    }
    trigger.setAttribute("aria-expanded","true");
    trigger.setAttribute("aria-controls",menu.id);
    trigger.closest(".page").append(menu);
    if (!point) trigger.scrollIntoView({block:"nearest",inline:"nearest"});
    positionMenu();
    if (!menu) return;
    (last ? menu.lastElementChild : menu.firstElementChild).focus({preventScroll:true});
    menu.onkeydown = event => {
      const items = [...menu.children], i = items.indexOf(document.activeElement);
      const positions = {ArrowDown:(i+1)%items.length,ArrowUp:(i+items.length-1)%items.length,Home:0,End:items.length-1};
      if (event.key in positions) { event.preventDefault(); items[positions[event.key]].focus(); }
      else if (event.key === "Escape") { event.preventDefault(); closeMenu(true); }
      else if (event.key === "Tab") closeMenu(true);
    };
  }
  function outside(event) {
    if (menu && !menu.contains(event.target) && !opener.contains(event.target)) closeMenu();
  }
  document.addEventListener("pointerdown",outside);
  document.addEventListener("focusin",outside);
  document.addEventListener("scroll",positionMenu,true);
  window.addEventListener("resize",positionMenu);

  function directory(page, columns) {
    const outer = byId(page + "-directory");
    const tools = el("div",null,"directory-tools"), filter = el("input"), count = el("span",null,"directory-count");
    const wrap = el("div",null,"table-wrap"), table = el("table"), head = table.createTHead().insertRow();
    const tbody = table.createTBody(), empty = el("p",null,"empty");
    const actions = el("div",null,"actions"), status = el("p",null,"notice");
    const inactive = el("label"), includeInactive = el("input");
    let rows = [], shown = [], specs = [], sort = null, descending = false, lastReply;
    filter.type = "search"; filter.placeholder = "Filter " + page; filter.setAttribute("aria-label",filter.placeholder);
    actions.id = page + "-actions"; status.id = page + "-notice"; status.setAttribute("role","status");
    table.setAttribute("aria-label", page === "nodes" ? "Cluster nodes" : "Registered chats");
    wrap.tabIndex = 0; wrap.setAttribute("role","region"); wrap.setAttribute("aria-label",table.getAttribute("aria-label"));
    tools.append(filter);
    if (page === "chats") {
      includeInactive.type = "checkbox";
      inactive.append(includeInactive," Show inactive chats"); inactive.hidden = true; tools.append(inactive);
      includeInactive.onchange = draw;
    }
    tools.append(count,actions); wrap.append(table,empty); outer.append(tools);
    if (page === "chats") {
      const active = el("section"), heading = el("div", null, "chat-group-heading");
      const list = el("div");
      list.id = "active-chats";
      heading.append(el("h2", "Active chats"), el("span", "Past 24 hours", "muted"));
      active.append(heading, list);
      outer.append(active, el("h2", "All chats", "chat-group-heading"));
    }
    outer.append(wrap,status);

    function rowControls(tr,row) {
      const cell = tr.insertCell(); cell.className = "directory-actions";
      const eligible = specs.filter(spec => row.actions?.includes(spec.kind));
      const label = row.name + " (" + row.id + ")";
      const more = eligible.filter(spec => !spec.destructive);
      if (page==="chats" && row.state==="Registered") more.push({kind:"inbox_activity",title:"Open Inbox messages"}, {kind:"inbox_settings",title:"Inbox settings…"});
      if (more.length) {
        const trigger = manageButton("⋯",() => showMenu(trigger,more,page,row),"row-action");
        trigger.setAttribute("aria-label","More actions for " + label);
        trigger.title = "More actions for " + row.name;
        trigger.dataset.control = "menu"; trigger.setAttribute("aria-haspopup","menu");
        trigger.setAttribute("aria-expanded","false");
        trigger.onkeydown = event => {
          if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
          event.preventDefault(); showMenu(trigger,more,page,row,event.key === "ArrowUp");
        };
        if (page === "nodes") tr.oncontextmenu = event => {
          event.preventDefault();
          const cell = event.target.closest("td") || tr;
          const rect = cell.getBoundingClientRect();
          const point = event.clientX || event.clientY
            ? {cell,x:event.clientX-rect.left,y:event.clientY-rect.top} : null;
          showMenu(trigger,more,page,row,false,point);
        };
        cell.append(trigger);
      }
      const remove = eligible.find(spec => spec.destructive);
      if (remove) {
        const control = manageButton("×",() => { control.focus(); openAction(page,remove,row); },"row-action remove");
        const verb = remove.title.replace(/…$/,"");
        control.title = verb + " · " + row.name;
        control.dataset.control = remove.kind;
        control.setAttribute("aria-label",verb + " " + label); cell.append(control);
      }
    }
    function draw() {
      const active = menu && tbody.contains(opener) ? opener : document.activeElement;
      const focusId = active.closest("tr")?.dataset.id, focusControl = active.dataset.control;
      if (menu && tbody.contains(opener)) closeMenu();
      const query = filter.value.trim().toLocaleLowerCase();
      const current = page === "chats" && !includeInactive.checked ? rows.filter(row => row.state === "Registered") : rows;
      shown = current.filter(row => columns.some(([k]) => String(row[k] ?? "").toLocaleLowerCase().includes(query)));
      if (page === "chats") window.gentCenter.filterChats(shown);
      if (sort) shown.sort((a,b) => String(a[sort] ?? "").localeCompare(String(b[sort] ?? ""),undefined,{numeric:true}) * (descending ? -1 : 1));
      let restore;
      tbody.replaceChildren();
      for (const row of shown) {
        const tr = tbody.insertRow(); tr.dataset.id = row.id;
        for (const [key] of columns) {
          const cell = tr.insertCell(); cell.textContent = row[key] || "—";
          if (key === "id") cell.className = "identifier";
          if (key === "state") {
            if (row.status_detail) cell.append(el("small",row.status_detail,"row-detail"));
            const receipt = row.rename_request;
            if (receipt) {
              const outcomes = {
                queued: "Rename to “" + receipt.name + "” queued. Refresh to check.",
                applied: "Rename to “" + receipt.name + "” applied.",
                unconfirmed: "Rename to “" + receipt.name + "” unconfirmed. " + (receipt.reason || "No decision received from the hosting node."),
                rejected: "Rename to “" + receipt.name + "” rejected. " + (receipt.reason || "")
              };
              if (outcomes[receipt.state]) cell.append(el("small",outcomes[receipt.state],"row-detail"));
            }
          }
        }
        rowControls(tr,row);
        if (row.id === focusId && focusControl) {
          restore = [...tr.querySelectorAll("button")].find(b => b.dataset.control === focusControl);
        }
      }
      if (focusId && focusControl) (restore || filter).focus({preventScroll:true});
      inactive.hidden = !rows.some(row => row.state !== "Registered");
      count.textContent = shown.length + " of " + current.length + " " + page;
      empty.textContent = query ? "No matching " + page + "." : "No " + page + " to show.";
      empty.hidden = !!shown.length;
      for (const th of head.querySelectorAll("[data-key]")) th.setAttribute("aria-sort", th.dataset.key === sort ? (descending ? "descending" : "ascending") : "none");
    }
    columns.forEach(([key,title]) => {
      const th = el("th"); th.scope="col"; th.dataset.key=key;
      th.append(button(title,() => { descending = sort === key && !descending; sort=key; draw(); }));
      head.append(th);
    });
    const actionHead = el("th","Actions","directory-actions"); actionHead.scope = "col"; head.append(actionHead);
    filter.addEventListener("input",draw);
    return reply => {
      const key = JSON.stringify([reply.rows,reply.actions]);
      if (key !== lastReply) {
        rows = reply.rows || []; specs = (reply.actions || []).filter(s => s.row);
        setActions(page,(reply.actions || []).filter(s => !s.row)); draw(); lastReply = key;
      } else if (page === "chats") {
        // Age out old shortcuts even when the directory itself hasn't changed.
        window.gentCenter.filterChats(shown);
      }
      if (!reply.error && status.dataset.queuedRename) notice(status.id,"");
      const pending = status.dataset.queuedUnregister;
      if (!reply.error && pending && rows.some(row => row.id === pending && row.state === "Revoked")) {
        notice(status.id,"Chat unregistered.");
      }
      readNotice(status.id,reply.error);
    };
  }
  return {...window.gentUI,present,closeDialog,setActions,completed,operationProgress,external,directory};
})();
