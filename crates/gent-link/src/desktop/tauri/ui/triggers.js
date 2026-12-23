(() => {
  const {byId, el, button, notice, present, request} = window.gentUI;
  const field = name => byId("trigger-" + name);
  const machine = field("machine"), chat = field("chat"), form = field("form"), list = field("list");
  let selected = null, jobs = [], chats = [], busy = false, editing = null, available = false;

  function controls() {
    machine.disabled = busy || !form.hidden || !machine.options.length;
    field("add").disabled = busy || !available || !form.hidden || !chats.length;
    field("save").disabled = busy || !available || !chat.value;
    field("cancel").disabled = busy;
    for (const control of list.querySelectorAll("button")) control.disabled = busy || !available || !form.hidden;
  }

  function send(op, fields) {
    if (busy) return;
    busy = true;
    controls();
    if (op === "triggers") window.gentUI.checking("triggers",true);
    else notice("trigger-notice","Saving changes…");
    request(op, fields).catch(() => receive({error:"Could not reach the supervisor. Refresh to try again."}));
  }

  function load() {
    if (busy) return;
    send("triggers", {node:selected});
  }

  function time(value) {
    if (value == null) return "—";
    return new Date(value * 1000).toLocaleString(undefined, {
      year:"numeric", month:"short", day:"numeric", hour:"numeric", minute:"2-digit", second:"2-digit", timeZoneName:"short"
    });
  }

  function cadence(s) {
    if (s.kind === "interval") return "Every " + s.seconds + " seconds";
    if (s.kind === "cron") return s.expression + " · " + s.timezone;
    return "Once · " + s.at;
  }

  function row(job) {
    const card = el("article", null, "card");
    const head = el("div", null, "card-line"), actions = el("div", null, "actions");
    if (chats.some(c => c.id === job.agent)) actions.append(button("Edit", () => open(job)));
    actions.append(button("Remove", () => {
      present("Remove trigger", [], "Remove", () => send("remove_wake_trigger", {
        node:selected, agent:job.agent, name:job.name
      }), [job.name + " · " + job.chat + " · " + machine.selectedOptions[0].text,
        "Future runs will stop. A queued prompt can still arrive, and a child launch already claimed can still start."], true);
    }));
    head.append(el("h2", job.name), actions); card.append(head);
    const detail = (label, value) => {
      const p = el("p", null, "lines"); p.append(el("strong", label + " "), String(value)); card.append(p);
    };
    detail("Owner chat", job.chat + " · " + job.provider + " · " + job.agent);
    detail("Cadence", cadence(job.schedule));
    const fresh = job.action.kind === "new_chat";
    detail("Action", fresh ? "Start a fresh one-off chat" : "Wake existing chat");
    detail("Prompt", job.prompt);
    if (fresh && job.action.context) detail("Context", job.action.context);
    detail("Next due", time(job.next_run_at));
    if (job.retry_at != null) detail("Retry at", time(job.retry_at));
    const run = job.last_run;
    if (run) {
      const states = {pending:"Pending", claimed:"Claimed · launch unconfirmed", started:"Started", failed:"Failed"};
      detail("Last run", (states[run.state] || run.state) + " · scheduled " + time(run.scheduled_at));
      if (run.retry_at != null) detail("Launch retry at", time(run.retry_at));
      if (run.child_id) detail("Child chat", run.child_id);
      if (run.error) detail("Run error", run.error);
    } else if (job.last_message_id) detail("Last scheduled message", job.last_message_id);
    else detail("Last run", "No run recorded");
    return card;
  }

  function receive(m) {
    window.gentUI.checking("triggers",false);
    busy = false;
    machine.replaceChildren();
    for (const n of m.machines || []) {
      machine.add(new Option(n.name + " · " + (n.status === "local" ? "this machine" : n.status) + " · " + n.id, n.id));
    }
    if (m.node != null) selected = m.node;
    machine.value = selected || "";
    if (m.notice) form.hidden = true;
    available = !m.error && Array.isArray(m.jobs);
    jobs = available ? m.jobs : [];
    chats = available ? m.chats : [];
    if (available && !form.hidden) {
      const priorChat = chat.value;
      populateChats(priorChat);
    }
    const cards = document.createDocumentFragment();
    for (const job of jobs) cards.append(row(job));
    list.replaceChildren(cards);
    if (available && !jobs.length) list.append(el("p", "No triggers on this machine.", "empty"));
    if (available && !chats.length) list.append(el("p", "Register a chat on this machine to create a trigger.", "muted"));
    notice("trigger-notice", [m.notice,m.operation_error,m.error].filter(Boolean).join(" "), !!(m.error || m.operation_error));
    controls();
  }

  function fields() {
    const kind = field("cadence").value, fresh = field("action").value === "new_chat";
    for (const [name, show] of [["seconds",kind==="interval"],["expression",kind==="cron"],["zone",kind==="cron"],
      ["at",kind==="once"],["context",fresh]]) {
      field(name).disabled = !show;
      field(name).parentElement.hidden = !show;
    }
    field("host-note").hidden = !fresh && !field("action").querySelector('[value="new_chat"]').disabled;
  }

  function populateChats(prior) {
    const fresh = field("action").value === "new_chat";
    const choices = fresh ? chats.filter(c => c.supports_new_chat) : chats;
    chat.replaceChildren();
    for (const c of choices) chat.add(new Option(c.name + " · " + c.provider + " · " + c.id, c.id));
    if (prior != null) chat.value = prior;
    if (!chat.value) {
      const placeholder = new Option(choices.length ? "Select an owner chat" : "No supported chats on this machine", "");
      chat.add(placeholder, 0);
      placeholder.disabled = true;
      placeholder.selected = true;
    }
  }

  function open(job) {
    if (busy || !available) return;
    editing = job;
    chat.disabled = !!job;
    field("name").value = job?.name || "";
    field("name").readOnly = !!job;
    field("form-title").textContent = job ? "Edit trigger" : "Create trigger";
    const fresh = field("action").querySelector('[value="new_chat"]');
    fresh.disabled = job ? !chats.find(c => c.id === job.agent)?.supports_new_chat : !chats.some(c => c.supports_new_chat);
    field("action").value = job?.action.kind || "wake_chat";
    populateChats(job?.agent);
    field("context").value = job?.action.context || "";
    field("prompt").value = job?.prompt || "";
    const schedule = job?.schedule || {kind:"interval"};
    field("cadence").value = schedule.kind;
    field("seconds").value = schedule.seconds ?? 1800;
    field("expression").value = schedule.expression || "";
    field("zone").value = schedule.timezone || "UTC";
    field("at").value = schedule.at || "";
    fields(); form.hidden = false; controls();
    (job ? field("prompt") : chat).focus();
  }

  machine.onchange = () => { selected = machine.value; jobs = []; chats = []; available = false; list.replaceChildren(); load(); };
  field("add").onclick = () => open(null);
  field("cancel").onclick = () => { form.hidden = true; controls(); (field("add").disabled ? machine : field("add")).focus(); };
  field("cadence").onchange = fields;
  field("action").onchange = () => { populateChats(editing?.agent || chat.value); fields(); controls(); };
  chat.onchange = controls;
  form.onsubmit = event => {
    event.preventDefault();
    if (busy || !available || !chat.value || !form.reportValidity()) return;
    const agent = chat.value, name = field("name").value, kind = field("cadence").value;
    if (!editing && jobs.some(j => j.agent === agent && j.name === name)) {
      notice("trigger-notice", "That chat already has a trigger with this name. Edit the existing trigger.", true);
      field("name").focus(); return;
    }
    const bytes = text => new TextEncoder().encode(text).length;
    if (!field("prompt").value.trim() || bytes(field("prompt").value) > 4096) {
      notice("trigger-notice", "Enter a prompt of 1–4096 UTF-8 bytes.", true);
      field("prompt").focus(); return;
    }
    if (field("action").value === "new_chat" && bytes(field("context").value) > 16384) {
      notice("trigger-notice", "Context must fit in 16,384 UTF-8 bytes.", true);
      field("context").focus(); return;
    }
    const schedule = kind === "interval" ? {kind,seconds:field("seconds").valueAsNumber} :
      kind === "cron" ? {kind,expression:field("expression").value.trim(),timezone:field("zone").value.trim()} :
      {kind,at:field("at").value.trim()};
    const action = {kind:field("action").value};
    if (action.kind === "new_chat") action.context = field("context").value;
    send("set_wake_trigger", {node:selected, agent, name, prompt:field("prompt").value, action, schedule});
  };
  window.gentTriggers = {load,receive};
})();
