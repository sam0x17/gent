// Trusted presenter shared by Gent Desktop and the paired Inbox web client.
// Only text and typed controls cross the bridge. No agent-supplied markup.
window.gentInbox = (() => {
  const root = document.getElementById("inbox"),
    mobile = document.body.hasAttribute("data-mobile");
  const tickets = new Map(),
    drafts = new Map();
  let selectedChat,
    selectedTag,
    config,
    token,
    view = "list",
    thread,
    active,
    filter = "",
    pending = false;
  let generation = 0,
    listDepth = 1,
    threadDepth = 1;
  const el = (tag, text, cls) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text != null) node.textContent = text;
    return node;
  };
  const group = (...nodes) => {
    const box = el("div", null, "actions");
    box.append(...nodes);
    return box;
  };
  const line = (...nodes) => {
    const box = group(...nodes);
    box.className = "card-line";
    return box;
  };
  const muted = (text) => el("span", text, "muted");
  const error = el("p", "", "error");
  error.setAttribute("role", "alert");
  const fail = (e) => {
    error.textContent = e.message || String(e);
    if (!mobile && root.hidden) window.gentUI.notice("bridge-error", error.textContent, true);
    error.scrollIntoView({ block: "nearest" });
  };
  const button = (title, run, cls) => {
    const b = el("button", title, cls);
    b.type = "button";
    b.onclick = async () => {
      if (b.disabled) return;
      b.disabled = true;
      try {
        error.textContent = "";
        await run();
      } catch (e) {
        fail(e);
      } finally {
        b.disabled = false;
      }
    };
    return b;
  };
  // WebKit treats native buttons as atomic controls, even with user-select:
  // text. Keep message content in the text flow and expose its action to
  // keyboard and assistive technology separately from pointer selection.
  function selectable(node, run, role = "button") {
    node.tabIndex = 0;
    if (role) node.setAttribute("role", role);
    node.onclick = async (event) => {
      if (event.detail && !getSelection()?.isCollapsed) return;
      if (event.target !== node && (!node.matches(".rich-text") ||
          event.target.closest("button,[role=link],pre,.md-spoiler"))) return;
      try {
        await run();
      } catch (e) {
        fail(e);
      }
    };
    node.onkeydown = (event) => {
      if (event.target !== node || !["Enter", " "].includes(event.key)) return;
      event.preventDefault();
      if (!event.repeat) node.click();
    };
    return node;
  }
  function labeled(title, control, cls = "field") {
    const l = el("label", title, cls);
    l.append(control);
    return l;
  }
  function select(entries, current, name) {
    const s = el("select");
    s.setAttribute("aria-label", name);
    for (const [key, text] of entries) s.add(new Option(text, key, false, key === current));
    return s;
  }
  function uuid() {
    const bytes = crypto.getRandomValues(new Uint8Array(16));
    let now = Date.now();
    for (let i = 5; i >= 0; --i) {
      bytes[i] = now % 256;
      now = Math.floor(now / 256);
    }
    bytes[6] = 112 | (bytes[6] & 15);
    bytes[8] = 128 | (bytes[8] & 63);
    return Array.from(
      bytes,
      (v, i) => ([4, 6, 8, 10].includes(i) ? "-" : "") + v.toString(16).padStart(2, "0"),
    ).join("");
  }
  function receive(m) {
    if (m.changed === true && !m.ticket) {
      dirty = true;
      // A full history read may still be paging through older replies.
      // Keep the badge and the first page moving independently. Leave
      // dirty set so the normal poll also reconciles alerts and deletions.
      if (polling || refreshing) void refreshOverview();
      else checkChanges();
      return;
    }
    const done = tickets.get(m.ticket);
    if (done) {
      tickets.delete(m.ticket);
      done(m);
    }
  }
  async function send(request) {
    if (mobile) {
      if (!token) throw Error("Pair this device first.");
      const response = await fetch("/api", {
        method: "POST",
        headers: { "Content-Type": "application/json", Authorization: "Bearer " + token },
        body: JSON.stringify(request),
        cache: "no-store",
        credentials: "omit",
        redirect: "error",
        signal: AbortSignal.timeout(60000),
      });
      if (!response.ok)
        throw Error(
          response.status === 401
            ? "Check the pairing key and origin."
            : "Gent Inbox is unavailable. Try again.",
        );
      const data = await response.json();
      if (data.error) throw Error(data.error);
      return data.result;
    }
    const ticket = uuid();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(
        () => receive({ ticket, error: "No receipt yet. Retry this submission." }),
        60000,
      );
      tickets.set(ticket, (m) => {
        clearTimeout(timer);
        if (m.error) reject(Error(m.error));
        else resolve(m.result);
      });
      window.gentUI.request("human", { ticket, request }).catch((e) => receive({ ticket, error: e.message }));
    });
  }
  const call = (kind, fields = {}) => send({ action: { kind, ...fields } });
  function login() {
    const card = el("div", null, "card"),
      key = el("input");
    key.type = "password";
    key.autocomplete = "off";
    card.append(
      el("h2", "Pair this device"),
      labeled("Inbox device key", key),
      error,
      button(
        "Connect",
        async () => {
          token = key.value.trim();
          try {
            await call("revision");
          } catch (e) {
            token = null;
            throw e;
          }
          sessionStorage.setItem("gent-inbox", token);
          start();
        },
        "primary",
      ),
    );
    root.replaceChildren(card);
  }
  function confirmDelete({ heading, title, summary, detail, note, remove }) {
    const dialog = el("dialog", null, "ib-delete");
    dialog.setAttribute("aria-labelledby", "ib-delete-title");
    dialog.setAttribute("aria-describedby", "ib-delete-detail");
    const label = el("h2", heading);
    label.id = "ib-delete-title";
    const description = el("p", detail);
    description.id = "ib-delete-detail";
    dialog.append(label);
    if (summary) dialog.append(el("p", summary, "muted"));
    dialog.append(description);
    if (note) dialog.append(el("p", note, "muted"));
    const cancel = button("Cancel", () => dialog.close());
    const confirm = button(title, async () => {
      dialog.close();
      await remove();
    }, "ib-destructive");
    cancel.autofocus = true;
    dialog.append(group(cancel, confirm));
    dialog.onclose = () => dialog.remove();
    document.body.append(dialog);
    dialog.showModal();
    cancel.focus();
  }
  const tags = window.gentInboxTags({
    el,
    button,
    selectable,
    labeled,
    line,
    group,
    select,
    call,
    fail,
    state: () => config,
    directory: () => directory,
    bindTag: mobile ? null : (...args) => desktop.bindTag(...args),
    confirmDelete,
    deleted: tagDeleted,
  });
  let manageTags = false,
    hostCheck = 0,
    hostRead = 0;
  async function refreshHosts() {
    const node = root.querySelector(".ib-hosts"),
      now = Date.now();
    if (!node || !config?.replicas || now < hostRead || document.hidden || root.hidden) return;
    const probe = now >= hostCheck;
    hostRead = now + (probe ? 1800 : 8000);
    if (probe) hostCheck = now + 60000;
    const data = await call(probe ? "refresh_hosts" : "settings");
    if (node.isConnected) {
      config.hosts = data.hosts;
      config.replicas = data.replicas;
      tags.hosts(node, data);
    }
  }
  function filterTag(name) {
    filter = tags.isAll(name) ? "" : name;
    if (!filter) pending = false;
    listDepth = 1;
    return back();
  }
  let directory, updateEditor,
    editingSettings = false;
  async function tagDeleted(name, chat, expected) {
    if (config?.tag_versions?.[name] !== expected) return load();
    delete config.tag_versions[name];
    if (chat) delete config.chats[chat];
    else {
      delete config.tags[name];
      for (const entry of Object.values(config.chats))
        entry.tags = entry.tags.filter((tag) => tag !== name);
    }
    if (filter === name) filter = "";
    if (chat && selectedChat === chat) selectedChat = null;
    if (!chat && selectedTag === name) selectedTag = null;
    window.gentHistory?.forgetTag(name, chat);
    desktop?.tagDeleted(name, chat);
    if (view === "settings") {
      editingSettings = true;
      updateEditor?.(name, chat);
    }
    desktop?.settingsChanged(config, directory);
    if (view !== "settings" && !root.hidden) await refreshActivity();
  }
  const previewKey = "gent-inbox-previews";
  async function previews(enabled) {
    if (!mobile) return send({ previews: { enabled } });
    if (enabled != null) localStorage.setItem(previewKey, String(enabled));
    return localStorage.getItem(previewKey) !== "false";
  }
  function previewSetting(routing) {
    const option = el("input");
    option.type = "checkbox";
    option.disabled = true;
    previews().then((value) => {
      option.checked = value;
      option.disabled = false;
    }).catch(fail);
    option.onchange = async () => {
      option.disabled = true;
      try {
        option.checked = await previews(option.checked);
      } catch (e) {
        option.checked = !option.checked;
        fail(e);
      } finally {
        option.disabled = false;
      }
    };
    routing.append(
      labeled("Show message previews in system notifications", option, "ib-chip"),
      muted("On this device only. Your system may show the sender and message on the lock screen."),
    );
  }
  function settings(panel) {
    const routing = el("div", null, "card");
    const away = el("input");
    away.type = "checkbox";
    away.checked = config.catch_all;
    away.onchange = async () => {
      away.disabled = true;
      try {
        await call("catch_all", { enabled: away.checked });
        config.catch_all = away.checked;
      } catch (e) {
        away.checked = !away.checked;
        fail(e);
      } finally {
        away.disabled = false;
      }
    };
    routing.append(
      labeled("Catch all questions", away, "ib-chip"),
      el(
        "p",
        "Include outstanding and new questions from every chat until you turn this off. Chat tags stay the same.",
        "muted",
      ),
    );
    previewSetting(routing);
    panel.append(routing);
    // Do not replace a form the user started editing during a refresh.
    editingSettings = false;
    for (const event of ["input", "click", "focusin"]) {
      panel.addEventListener(
        event,
        () => {
          editingSettings = true;
        },
        true,
      );
    }
    updateEditor = tags.settings(panel, directory, selectedChat, manageTags, selectedTag, (id, manage, tag) => {
      selectedTag = tag;
      selectedChat = id;
      manageTags = manage;
      desktop?.settingsChanged(config, directory);
    });
    hostCheck = hostRead = 0;
  }

  async function upload(item, progress) {
    if (item.id) return item.id;
    const f = item.file,
      step = 192 * 1024;
    for (let offset = 0; offset < f.size || offset === 0; offset += step) {
      const bytes = new Uint8Array(await f.slice(offset, offset + step).arrayBuffer());
      let raw = "";
      for (let j = 0; j < bytes.length; j += 8192) raw += String.fromCharCode(...bytes.subarray(j, j + 8192));
      progress?.("Uploading " + f.name + " · " + Math.floor(100 * offset / Math.max(1, f.size)) + "%");
      const r = await send({
        chunk: { upload: item.upload, name: f.name, mime: f.type, size: f.size, offset, data: btoa(raw) },
      });
      if (r.id) {
        item.id = r.id;
        return r.id;
      }
    }
    throw Error(f.name + " was not imported. Retry this message.");
  }
  function draftFor(id) {
    if (!drafts.has(id))
      drafts.set(id, { text: "", values: Object.create(null), files: new Map(), zones: new Map() });
    return drafts.get(id);
  }
  const count = (d) => Array.from(d.files.values()).reduce((n, a) => n + a.length, 0);
  function fileField(box, f, d, refreshers) {
    const accept = f.accept || [],
      picker = el("input"),
      selected = el("div"),
      capacity = el("p", null, "ib-capacity muted");
    picker.type = "file";
    picker.multiple = f.multiple;
    picker.accept = accept.join(",");
    picker.setAttribute("aria-label", f.label);
    const items = d.files.get(f.id) || [];
    d.files.set(f.id, items);
    const update = () => refreshers.forEach((fn) => fn());
    refreshers.push(() => {
      capacity.textContent =
        (accept.join(", ") || "Any type") + " · 32 MiB each · " + (4 - count(d)) + " of 4 slots left";
      picker.disabled = count(d) >= 4 || (!f.multiple && items.length > 0);
      selected.replaceChildren();
      for (const item of items) {
        const row = el("div", null, "ib-file");
        row.append(
          el("span", item.file.name + " · " + item.file.size.toLocaleString() + " bytes"),
          button("Remove", () => {
            items.splice(items.indexOf(item), 1);
            update();
          }),
        );
        selected.append(row);
      }
    });
    picker.onchange = () => {
      const files = Array.from(picker.files);
      picker.value = "";
      error.textContent = "";
      for (const file of files) {
        if (count(d) >= 4 || (!f.multiple && items.length)) {
          fail(Error(file.name + " exceeds the file count. Remove another file first."));
          break;
        }
        if (file.size > 32 * 1024 * 1024) {
          fail(Error(file.name + " exceeds 32 MiB. Choose a smaller file."));
          break;
        }
        if (
          accept.length &&
          !accept.some((s) => {
            const type = s.toLowerCase();
            return type.startsWith(".")
              ? file.name.toLowerCase().endsWith(type)
              : type.endsWith("/*")
                ? file.type.startsWith(type.slice(0, -1))
                : type === file.type;
          })
        ) {
          fail(Error(file.name + " requires a different type. Choose " + accept.join(", ") + ". "));
          break;
        }
        items.push({ file, upload: uuid() });
      }
      update();
    };
    box.append(capacity, picker, selected);
  }
  function control(box, f, d, refreshers) {
    const value = d.values[f.id],
      choices = group();
    if (f.kind === "file") return fileField(box, f, d, refreshers);
    if (["yes_no", "single", "multiple"].includes(f.kind)) {
      for (const option of f.kind === "yes_no" ? [true, false] : f.options) {
        const cb = el("input");
        cb.type = f.kind === "multiple" ? "checkbox" : "radio";
        cb.name = "field-" + f.id;
        cb.checked = f.kind === "multiple" ? !!value?.includes(option) : value === option;
        cb.onchange = () => {
          if (f.kind !== "multiple") d.values[f.id] = option;
          else
            d.values[f.id] = f.options.filter((_, i) => choices.children[i].querySelector("input").checked);
        };
        choices.append(
          labeled(typeof option === "boolean" ? (option ? "Yes" : "No") : option, cb, "ib-chip"),
        );
      }
      box.append(choices);
      return;
    }
    const input = el("input");
    input.type = f.kind === "date_time" ? "datetime-local" : f.kind;
    input.setAttribute("aria-label", f.label);
    input.value = value ?? "";
    if (f.kind === "number") {
      input.step = "any";
      if (f.min != null) input.min = f.min;
      if (f.max != null) input.max = f.max;
      box.append(
        muted(
          [f.unit, f.min != null ? "Min " + f.min : "", f.max != null ? "Max " + f.max : ""]
            .filter(Boolean)
            .join(" · "),
        ),
      );
    }
    input.oninput = () => {
      d.values[f.id] = input.value;
    };
    box.append(labeled("", input));
    if (f.kind === "date_time") {
      const zone = el("input");
      zone.value = d.zones.get(f.id) || Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
      zone.oninput = () => d.zones.set(f.id, zone.value);
      zone.oninput();
      box.append(labeled("Time zone", zone));
    }
  }
  // Validate synchronously before taking the draft out of the composer.
  // The returned operation owns its fields, attachments and exact retry ID.
  function submission(m, mode, choice, d) {
    if (m.secret_entry) throw Error("Use private entry in Gent Desktop.");
    const answers = Object.create(null);
    if (mode === "choice") answers[m.fields[0].id] = choice;
    if (mode === "form") {
      for (const f of m.fields) {
        const val = d.values[f.id];
        if (f.kind === "file") {
          if (!d.files.get(f.id)?.length) throw Error("Choose a file for " + f.label + ".");
        } else {
          if (val == null || !String(val).trim()) throw Error("Answer " + f.label + " before sending.");
          if (f.kind === "date_time") {
            const zone = d.zones.get(f.id).trim();
            try {
              new Intl.DateTimeFormat("en", { timeZone: zone });
            } catch {
              throw Error("Check the time zone for " + f.label + ".");
            }
            answers[f.id] = val + " " + zone;
          } else if (f.kind === "number") {
            const n = Number(val);
            if (!Number.isFinite(n) || n < f.min || n > f.max)
              throw Error("Check the range for " + f.label + ".");
            answers[f.id] = n;
          } else answers[f.id] = val;
        }
      }
    }
    return async (progress) => {
      const files = Object.create(null);
      if (mode === "form") {
        for (const [key, items] of d.files) {
          files[key] = [];
          for (const item of items) {
            try {
              files[key].push(await upload(item, progress));
            } catch (e) {
              throw Error(item.file.name + " · " + e.message);
            }
          }
        }
      }
      const request = mode === "room"
        ? { ...m.route, text: d.text }
        : { message_id: m.id, answers, files, text: mode === "choice" ? "" : d.text };
      if ((mode === "text" || mode === "room") && d.extra?.length) {
        request.attachments = [];
        for (const item of d.extra) request.attachments.push(await upload(item, progress));
      }
      const signature = JSON.stringify(request);
      if (d.signature !== signature) {
        d.signature = signature;
        d.id = uuid();
      }
      const action = mode === "room" ? (m.direct ? "direct" : "send") : "reply";
      // Only an ordinary, completely assembled submission can be retried.
      // Preserve the exact ID, audience, attachment references and answers.
      const payload = { ...request, request_id: d.id };
      const delays = [1000, 3000];
      for (let attempt = 0; ; attempt++) {
        progress("Sending…");
        try {
          return await call(action, payload);
        } catch (error) {
          const transient = [
            "Inbox busy. Try again.", "Supervisor unavailable", "No receipt yet. Retry this submission.",
            "Gent Inbox is unavailable. Try again.",
          ].includes(error.message) || (mobile && (error.name === "TimeoutError" || error instanceof TypeError));
          if (!transient || attempt >= delays.length) throw error;
          progress("Connection interrupted · Retrying…");
          await new Promise(resolve => setTimeout(resolve, delays[attempt]));
        }
      }
    };
  }
  function restoreDraft(id, d) {
    const current = drafts.get(id);
    if (current && (current.text || current.extra?.length || count(current) ||
        Object.values(current.values).some(v => String(v).length)))
      throw Error("Finish or clear your current draft before editing the previous message.");
    drafts.set(id, d);
  }

  function submit(m, mode, choice, background = false) {
    if (mode !== "text" && outbox.answering(m.id)) return;
    // A choice must never send or discard text currently being typed.
    const d = mode === "choice" ? {} : draftFor(m.id);
    const deliver = submission(m, mode, choice, d);
    const items = mode === "form" ? [...d.files.values()].flat() : d.extra || [];
    const attachments = items.map(({file}) => ({ name:file.name, byte_length:file.size }));
    if (mode === "text" && !d.text.trim() && !attachments.length) throw Error("Write a reply first.");
    const preview = mode === "choice" ? (typeof choice === "boolean" ? choice ? "Yes" : "No" : choice)
      : d.text || (mode === "form" ? "Form answers" : "Attached " + attachments.map(f => f.name).join(", "));
    if (mode !== "choice") drafts.delete(m.id);
    const job = {m, mode, draft:d, preview, attachments, files:items.length, deliver, background};
    if (desktop) desktop.enqueue(job);
    else {
      if (!background && mode !== "choice") replaceComposer(m);
      outbox.enqueue(job);
    }
    clearAlerts(new Set([m.id]));
  }
  function quick(m, box, sendChoice) {
    box.dataset.answerFor = m.id;
    box.inert = outbox.answering(m.id);
    const f = m.fields[0];
    for (const v of f.kind === "yes_no" ? [true, false] : f.options) {
      box.append(button(typeof v === "boolean" ? (v ? "Yes" : "No") : v, () => sendChoice(v), "ib-choice"));
    }
  }
  // Keep the quote out of the draft and the outgoing message. Use the same
  // safe text as inline references, including for spoilers and private links.
  function replyContext(m, jump) {
    const strip = el("div", null, "reply-context");
    const source = button("", jump, "reply-source");
    source.title = "Jump to original message";
    source.dataset.message = m.id;
    const details = el("span", null, "reply-details");
    details.id = "reply-details";
    const heading = el("span", null, "reply-heading");
    const target = m.chat_tag ? "#" + m.chat_tag : m.name;
    const name = el("strong", target);
    name.title = target;
    heading.append("Replying to ", name, when(m));
    const summary = excerpt(m, 240) || (m.attachments?.length ? "Attachment" : "Message");
    const quote = el("span", (m.user ? "You · " : "") + summary, "reply-excerpt");
    quote.dir = "auto";
    details.append(heading, quote);
    source.setAttribute("aria-label", "Jump to original message · " + target + " · " + quote.textContent);
    if (desktop) source.append(window.gentIcons.avatar(m.chat));
    source.append(details);
    strip.append(source);
    return strip;
  }
  function composer(card, m, formOnly = false) {
    const d = draftFor(m.id),
      refreshers = [];
    const standalone =
      m.needs_input && !m.resolution && m.fields.length === 1 && ["yes_no", "single"].includes(m.fields[0].kind);
    if (standalone) {
      const choices = group(),
        f = m.fields[0];
      if (f.label !== m.text) card.append(el("p", f.label));
      quick(m, choices, (v) => submit(m, "choice", v));
      card.append(choices);
    } else if (m.needs_input && !m.resolution && m.fields.length) {
      const form = el("div");
      form.dataset.answerFor = m.id;
      form.inert = outbox.answering(m.id);
      card.append(form);
      for (const f of m.fields) {
        const box = el("fieldset");
        box.append(el("legend", f.label));
        control(box, f, d, refreshers);
        form.append(box);
      }
      refreshers.forEach((fn) => fn());
      form.append(
        button(
          "Send answers",
          () => {
            if (d.extra?.length)
              throw Error("Remove the separate attachments first or send a free-text reply.");
            return submit(m, "form");
          },
          "primary",
        ),
      );
    }
    if (formOnly) return;
    const text = el("textarea");
    text.value = d.text;
    text.rows = 2;
    text.maxLength = 32768;
    text.placeholder = "Write a reply…";
    text.setAttribute("aria-describedby", "reply-details");
    text.oninput = () => {
      d.text = text.value;
    };
    card.append(
      replyContext(m, () => card.querySelector(".ib-message").scrollIntoView({block:"center"})),
      labeled(m.needs_input && !m.resolution && m.fields.length ? "Or reply in your own words" : "Reply", text),
      button("Send reply", () => submit(m, "text"), "primary"),
    );
  }
  function tagsFor(m, card) {
    const chips = group();
    const editTags = () => {
      const chosen = new Set(m.tags),
        box = tags.sharedPicker(chosen).root;
      const save = button("Save", async () => {
        save.textContent = "Saving…";
        box.inert = cancel.disabled = true;
        try {
          await call("retag", { message_id: m.id, tags: [...chosen] });
          desktop?.endTagEdit(card);
          await (desktop ? refreshActivity() : load());
        } finally {
          box.inert = cancel.disabled = false;
          save.textContent = "Save";
        }
      });
      const cancel = button("Cancel", () => {
        if (desktop) return desktop.endTagEdit(card);
        return load();
      });
      chips.replaceChildren(box, save, cancel);
    };
    if (desktop) editTags();
    else chips.append(button("Edit tags", editTags));
    card.append(chips);
  }
  const status = (m) =>
    m.secret_entry?.submitted ? "Awaiting confirmation" :
    m.secret_entry?.state === "expired" ? "Expired" :
    m.secret_entry?.state === "entering" ? "In progress" :
    m.needs_input && m.resolution ? "Follow-up" :
    m.needs_input
      ? "Needs input"
      : m.resolution === "answered_in_chat"
        ? "Answered in chat"
        : m.resolution === "answered"
          ? "Answered"
          : m.resolution === "withdrawn"
            ? "Withdrawn"
            : m.delivery
              ? {
                  pending: "Awaiting node receipt",
                  at_node: "Received by node · Awaiting chat acknowledgment",
                  delivered: "Delivered",
                  refused: "Refused",
                  expired: "Expired",
                }[m.delivery]
              : "";
  function when(m) {
    const date = new Date(m.at * 1000),
      time = el(
        "time",
        date.toLocaleString(undefined, {
          ...(!mobile && date.toDateString() === new Date().toDateString()
            ? {}
            : { month: "short", day: "numeric" }),
          hour: "numeric",
          minute: "2-digit",
        }),
        "muted",
      );
    time.title = date.toLocaleString();
    return time;
  }
  // Shared with the paired client. Read is a receipt, Handled is an
  // independent, reversible decision. Neither action submits a form.
  function paintFlag(node, value, saving) {
    node.setAttribute("aria-busy", String(saving));
    if (node.dataset.flag === "read") {
      node.hidden = value;
    } else if (node.dataset.flag === "reaction") {
      for (const option of node.children) {
        const selected = option.dataset.emoji === value;
        option.setAttribute("aria-pressed", String(selected));
        option.title = (selected ? "Remove reaction" : option.getAttribute("aria-label")) +
          " · No reply requested" + (node.dataset.question === "true" ? " · Leaves Handled unchanged" : "");
      }
    } else {
      node.setAttribute("aria-checked", String(value));
      node.title = value ? "Mark for follow-up" : "Mark handled without replying";
      const status = node.parentElement?.querySelector(".handling-status");
      if (status) status.textContent = saving ? "Saving…" : "";
    }
  }
  function messageFlags(m, setHandled, jobs) {
    const controls = el("span", null, "message-flags");
    function add(node, flag) {
      node.dataset.message = m.id;
      node.dataset.flag = flag;
      const job = jobs?.get(flag + m.id);
      controls.append(node);
      paintFlag(node, job?.desired ?? !!m[flag], !!job);
    }
    const dot = el("i", null, "unread-dot");
    dot.setAttribute("role", "img");
    dot.setAttribute("aria-label", "Unread");
    dot.title = "Unread";
    add(dot, "read");
    if (m.handled != null) {
      const status = el("small", "", "handling-status");
      status.setAttribute("role", "status");
      controls.append(status);
      const control = el("button", null, "completion");
      control.type = "button";
      control.setAttribute("role", "checkbox");
      control.setAttribute("aria-label", "Handled");
      const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      svg.setAttribute("viewBox", "0 0 24 24");
      svg.setAttribute("aria-hidden", "true");
      const path = document.createElementNS(svg.namespaceURI, "path");
      path.setAttribute("d", "m5 12.5 4.5 4.4L19.5 7");
      svg.append(path);
      control.append(svg);
      control.onclick = () => setHandled(control.getAttribute("aria-checked") !== "true", control);
      add(control, "handled");
    }
    return controls;
  }

  function reactions(m, change, job) {
    const control = el("span", null, "reaction-control");
    const toggle = el("button", "React", "reaction-toggle");
    toggle.type = "button";
    const expand = open => toggle.setAttribute("aria-expanded", String(open));
    expand(false);
    toggle.onclick = () => expand(toggle.getAttribute("aria-expanded") !== "true");
    control.onkeydown = event => {
      if (event.key === "Escape" && toggle.getAttribute("aria-expanded") === "true") {
        event.stopPropagation();
        expand(false);
        toggle.focus();
      }
    };
    const strip = el("span", null, "reactions");
    strip.setAttribute("role", "group");
    strip.setAttribute("aria-label", "React without replying");
    strip.dataset.message = m.id;
    strip.dataset.flag = "reaction";
    strip.dataset.question = String(m.handled != null);
    for (const [emoji, label] of [["👍", "thumbs up"], ["💯", "100"], ["✅", "check mark"]]) {
      const option = el("button", emoji);
      option.type = "button";
      option.dataset.emoji = emoji;
      option.setAttribute("aria-label", "React with " + label);
      option.onclick = () => {
        expand(false);
        change(option.getAttribute("aria-pressed") === "true" ? null : emoji, strip);
      };
      strip.append(option);
    }
    paintFlag(strip, job ? job.desired : m.reaction, !!job);
    control.append(toggle, strip);
    return control;
  }

  // Only rendered message bodies count. Reading a preview, a clipped row
  // behind a dialog or a collapsed thread must not clear its badge.
  function visibleBodies(box, selector, hover) {
    const ids = new Set();
    if (!box?.isConnected || !box.clientHeight || !focused() ||
        document.querySelector('dialog[open], [role="menu"]:not([hidden])')) return ids;
    const frame = box.getBoundingClientRect();
    for (const body of box.querySelectorAll(selector)) {
      const id = body.closest("[data-id]")?.dataset.id;
      if (!id || id.startsWith("local-")) continue;
      const rect = body.getBoundingClientRect();
      const top = Math.max(frame.top, rect.top, 0), bottom = Math.min(frame.bottom, rect.bottom, innerHeight);
      if (bottom <= top) continue;
      // A direct hit also works at the edge of a long post, or when a
      // floating control covers the midpoint but the text is still visible.
      if (body.contains(hover) || (bottom - top >= Math.min(rect.height * 0.8, 64) &&
          body.contains(document.elementFromPoint((rect.left + rect.right) / 2, (top + bottom) / 2))))
        ids.add(id);
    }
    return ids;
  }
  // Only a conversation with its latest post actually in view can advance
  // past older posts. Mixed feeds use individual visible rows instead.
  function atEnd(box, visible) {
    return visible.has(box.lastElementChild?.dataset.id) &&
      box.scrollHeight - box.scrollTop - box.clientHeight <= 2;
  }

  // A recent real gesture and a short dwell, with another visibility check
  // before writing. Continuous mouse movement must not postpone the receipt.
  function trackReading(candidates, commit) {
    let activeUntil = 0, timer, pointer;
    const held = new Set();
    const active = () => performance.now() < activeUntil && focused() && !root.hidden && view === "list";
    function cancel() {
      clearTimeout(timer);
      timer = undefined;
    }
    function reset() {
      cancel();
      pointer = null;
      held.clear();
    }
    function unread() {
      // Recheck the hit on both samples. Scrolling or refreshing can
      // put a different post under a stationary mouse.
      const hit = pointer && document.elementFromPoint(pointer.x, pointer.y);
      const hover = hit && hit.closest("article")?.dataset.id === pointer.id ? hit : null;
      return candidates(hover).filter(m => !m.user && !m.read && !held.has(m.id));
    }
    function check() {
      if (!active() || timer) return;
      timer = setTimeout(() => {
        timer = undefined;
        if (!active()) return;
        const visible = unread();
        if (!visible.length) return;
        const sample = new Set(visible.map(m => m.id));
        timer = setTimeout(() => {
          timer = undefined;
          if (!active()) return;
          const current = unread();
          const seen = current.filter(m => sample.has(m.id)).slice(0, 64);
          if (seen.length) commit(seen);
          // Scrolling or a live arrival can reveal another unread row while
          // the previous sample is waiting. Give that row its own dwell.
          if (current.length > seen.length) check();
        }, 350);
      }, 60);
    }
    function gesture(event) {
      if (!event.isTrusted || !focused() || root.hidden || view !== "list") return;
      if (event.type === "pointermove" || event.type === "mousemove") {
        const id = event.target.closest?.("article")?.dataset.id;
        pointer = id ? {id, x:event.clientX, y:event.clientY} : null;
      } else pointer = null;
      activeUntil = performance.now() + 12000;
      check();
    }
    for (const kind of ["pointermove", "mousemove", "pointerdown", "keydown", "wheel", "touchstart"])
      window.addEventListener(kind, gesture, {capture:true, passive:true});
    // Opening Inbox or a Chat starts with the feed hidden on pointerdown.
    // Count the completed navigation once its click reaches the window.
    window.addEventListener("click", gesture);
    window.addEventListener("mouseout", event => { if (!event.relatedTarget) pointer = null; });
    const idle = () => { activeUntil = 0; pointer = null; cancel(); };
    window.addEventListener("blur", idle);
    document.addEventListener("visibilitychange", idle);
    return { check, reset, idle, hold: id => held.add(id), release: id => held.delete(id) };
  }
  // One owner transaction per sample. A screenful of individual requests
  // can otherwise fill the Desktop supervisor's concurrent request slots.
  function saveReads(rows) {
    return rows.length === 1 ? call("read", {message_id:rows[0].id}) :
      call("read_messages", {inbox:scope, message_ids:rows.map(m => m.id)});
  }
  // A paired thread can redraw mid-request (for example on a read
  // receipt). Keep the newest tap visible and serialize writes by ID.
  const pairedReactions = new Map();
  async function pairedReact(m, value, strip) {
    paintFlag(strip, value, true);
    const active = pairedReactions.get(m.id);
    if (active) {
      active.desired = value;
      return;
    }
    const job = { desired:value };
    pairedReactions.set(m.id, job);
    const inbox = scope;
    let saved = m.reaction ?? null;
    try {
      while (saved !== job.desired && pairedReactions.get(m.id) === job) {
        const reaction = job.desired;
        await call("react", { inbox, message_id:m.id, reaction });
        saved = reaction;
      }
    } catch (error) {
      if (pairedReactions.get(m.id) === job) fail(error);
    } finally {
      if (pairedReactions.get(m.id) === job) {
        pairedReactions.delete(m.id);
        const visible = pairedPage?.messages.find(row => row.id === m.id);
        if (visible) visible.reaction = saved;
        for (const node of root.querySelectorAll(".reactions"))
          if (node.dataset.message === m.id) paintFlag(node, saved, false);
        void refreshActivity();
      }
    }
  }
  // Replace just this card on send or edit. Never lock the whole Inbox
  // while an upload, daemon response or a different conversation is pending.
  function replaceComposer(m) {
    if (!pairedPage || pairedPage.thread !== m.thread || !pairedPage.detail.isConnected) return;
    const {detail, messages} = pairedPage;
    const current = messages.find(row => row.id === m.id);
    const card = [...detail.children].find(row => row.dataset.id === m.id);
    if (!current || !card) return;
    card.replaceWith(message(current, messages));
  }
  function message(m, messages) {
    const card = el("article");
    card.dataset.id = m.id;
    card.dataset.own = m.user;
    card.dataset.active = active === m.id;
    const heading = line(el("strong", m.user ? "You" : m.name), when(m));
    if (!m.user) {
      heading.append(messageFlags(m, async (handled, control) => {
        if (control.disabled) return;
        control.disabled = true;
        paintFlag(control, handled, true);
        try {
          await call("handle", {message_id:m.id, handled});
          if (card.isConnected) await load();
        } catch (error) {
          paintFlag(control, m.handled, false);
          fail(error);
        } finally { control.disabled = false; }
      }));
    }
    card.append(heading);
    if (m.reply_to) {
      const p = messages.find((a) => a.id === m.reply_to);
      card.append(muted("In reply to " + (p ? excerpt(p, 90) : m.reply_to.slice(0, 8))));
    }
    const body = el("p", null, "ib-message");
    body.append(tags.text(m.text, filterTag));
    const badges = group(...tags.badges(m, filterTag));
    if (!m.user && active === m.id) badges.append(button(m.read ? "Mark unread" : "Mark read", async () => {
      if (m.read) pairedReader.hold(m.id);
      else pairedReader.release(m.id);
      await call(m.read ? "unread" : "read", {message_id:m.id});
      if (card.isConnected) await load();
    }, "ib-read-action"));
    card.append(badges, body);
    for (const f of m.attachments)
      card.append(el("p", f.name + " · " + f.byte_length.toLocaleString() + " bytes"));
    if (m.attachments.length)
      card.append(muted("Delivery confirms the message only. File download is unconfirmed."));
    if (status(m)) card.append(el("p", status(m), "ib-state"));
    if (!m.user) card.append(reactions(m,
      (value, strip) => pairedReact(m, value, strip), pairedReactions.get(m.id)));
    if (m.secret_entry) {
      if (m.secret_entry.submitted) card.append(muted("••••••••"));
      else if (m.needs_input) card.append(muted("Use private entry in Gent Desktop or your trusted terminal."));
      return card;
    }
    if (active === m.id) {
      tagsFor(m, card);
      composer(card, m);
    } else card.append(button(m.needs_input ? "Answer" : "Reply", () => open(m, true)));
    return card;
  }
  // API pages run backwards for pagination. Merge the displayed timestamps
  // without changing that cursor order, including on a partial cache hit.
  const byTime = (a, b) => a.at - b.at || a.seq - b.seq;
  function timeline(messages, group) {
    // Handled (false), open (true), then unsectioned fresh sends (null).
    const rank = m => group(m) ?? 2;
    return messages.slice().sort((a, b) =>
      (group && rank(a) - rank(b)) ||
      byTime(a, b));
  }
  function questionHeading(open) {
    return el("h2", open ? "Needs input" : "Handled", "ib-section");
  }
  // Anchor to a visible message, not to total height. Earlier pages, a new
  // arrival and a removal can all land in the same refresh.
  function readingPosition(box, moving) {
    if (!box?.clientHeight || box.scrollHeight - box.scrollTop - box.clientHeight <= 2) return null;
    const top = box.getBoundingClientRect().top;
    const marks = [];
    for (const row of box.children) {
      if (!row.dataset.id || row.dataset.id === moving) continue;
      const rect = row.getBoundingClientRect();
      if (rect.bottom > top) marks.push([row.dataset.id, rect.top - top]);
      if (marks.length === 2) break;
    }
    return { y: box.scrollTop, marks };
  }
  function placeReader(box, position) {
    if (!position) {
      box.scrollTop = box.scrollHeight;
      return;
    }
    const top = box.getBoundingClientRect().top;
    for (const [id, offset] of position.marks) {
      const row = [...box.children].find(item => item.dataset.id === id);
      if (row) {
        box.scrollTop += row.getBoundingClientRect().top - top - offset;
        return;
      }
    }
    box.scrollTop = position.y;
  }
  async function pageThrough(query, depth, kind = "list", anchor) {
    const messages = [];
    let next = null;
    // A reference can point outside the latest page. Stop at its
    // sequence even when the selected message was deleted.
    const version = generation;
    let loaded = 0;
    while (loaded < depth || (anchor?.seq && next > anchor.seq)) {
      loaded++;
      const page = await call(kind, { ...query, after: next });
      messages.push(...page.messages);
      if (page.next && next && page.next >= next) throw Error("Inbox history did not advance. Try again.");
      next = page.next;
      if (!next || generation !== version) break;
    }
    return { messages, next, loaded };
  }
  // Fetch both groups independently. A long archive must never push an
  // outstanding request off the first page. A concurrent change can appear
  // in both reads, so keep only one copy per ID.
  async function questionPage(query, depth, desktopSettings) {
    // Paint the latest page of each group first. The full view follows
    // both cursors to the end, independent of read or handled state.
    // The four-card Control Center only needs the first page.
    const groups = [false, true].map(handled =>
      pageThrough({...query, handled}, depth, "activity"));
    // Only Desktop's full timeline needs inline replies. Check the local
    // daemon's capabilities during an upgrade before using a new filter.
    if (desktopSettings) groups.push(desktopSettings.then(settings =>
      settings.question_replies ? pageThrough({...query, question_replies:true}, depth, "activity") : null));
    const [open, done, replies] = await Promise.all(groups);
    const entries = new Map();
    for (const m of [...open.messages, ...done.messages])
      if (m.handled != null || m.question || m.secret_entry) entries.set(m.id, m);
    for (const m of replies?.messages || [])
      if (m.question_id) entries.set(m.id, m);
    const messages = [...entries.values()].sort((a,b) => b.seq - a.seq);
    return {messages, next:open.next || done.next || replies?.next || null};
  }
  function expandHistory(version, expand) {
    requestAnimationFrame(() => {
      if (version === generation && !root.hidden && view === "list" && expand()) void load();
    });
  }
  let activeMessage, listPosition, pairedPage;
  const pairedReader = mobile && trackReading(() => {
    if (!thread || pairedPage?.thread !== thread || refreshing) return [];
    const visible = visibleBodies(pairedPage.detail, ".ib-message");
    const caughtUp = atEnd(pairedPage.detail, visible);
    return pairedPage.messages.filter(m => (caughtUp || visible.has(m.id)) && !m.savingRead);
  }, async rows => {
    const page = pairedPage;
    for (const m of rows) m.savingRead = true;
    try {
      await saveReads(rows);
      for (const m of rows) m.read = true;
      if (page === pairedPage && page.detail.isConnected) {
        clearAlerts(new Set(rows.map(m => m.id)));
        await refreshActivity();
      }
    } catch (error) { if (page === pairedPage) fail(error); }
    finally { for (const m of rows) delete m.savingRead; }
  });
  async function open(m, pinpoint = false) {
    view = "list";
    if (desktop) {
      window.gentHistory.record();
      desktop.target(m);
      return load();
    }
    activeMessage = { seq: m.seq };
    if (thread !== m.thread) { threadDepth = 1; pairedReader.reset(); }
    thread = m.thread;
    active = m.id;
    await load();
    if (pinpoint) root.querySelector("article[data-active=true]")?.scrollIntoView({ block: "nearest" });
  }
  function back() {
    if (mobile) { pairedReader.reset(); pairedPage = null; pairedReactions.clear(); }
    active = activeMessage = null;
    thread = null;
    return load();
  }
  async function messages(panel, version) {
    panel.className = "ib-conversations";
    const list = el("div", null, "ib-list"),
      detail = el("div", null, "ib-thread"),
      layout = el("div", null, "ib-layout");
    const top = line(
      group(
        ...[false, true].map((p) => {
          const b = button(p ? "Needs input" : "#all-messages", () => {
            pending = p;
            if (!p) filter = "";
            listDepth = 1;
            return back();
          });
          b.setAttribute("aria-pressed", String(p ? pending : !pending && !filter));
          return b;
        }),
      ),
    );
    top.classList.add("ib-top");
    const tag = select(
      [
        ["", "All tags"],
        ...Object.keys(config.tags).map((k) => [k, "#" + k]),
        ...Object.values(config.chats)
          .filter((c) => c.chat_tag)
          .map((c) => [c.chat_tag.name, "#" + c.chat_tag.name]),
      ],
      filter,
      "Filter by tag",
    );
    tag.onchange = () => {
      filter = tag.value;
      listDepth = 1;
      back().catch(fail);
    };
    top.append(tag);
    panel.append(top, layout);
    const [page, opened] = await Promise.all([
      pending ? questionPage({tag:filter || null}, listDepth) :
        pageThrough({tag:filter || null, roots:true}, listDepth, "activity"),
      thread ? pageThrough({ thread }, threadDepth, "list", activeMessage) : null,
    ]);
    if (version !== generation) return;
    // Root pages already contain one item per thread. In Needs input
    // each individual question gets a row, even within the same thread.
    let section;
    for (const m of timeline(page.messages, pending && (m => m.needs_input))) {
      const needs = m.needs_input, unread = !m.read || m.unread_replies;
      if (pending && section !== needs) {
        list.append(questionHeading(needs));
        section = needs;
      }
      const row = button("", () => open(m));
      row.setAttribute("aria-current", String(pending ? active === m.id : thread === m.thread));
      row.setAttribute("aria-label", m.name + " · " + excerpt(m, 180) + (needs ? " · Needs input" : pending ? " · Handled" : ""));
      row.append(
        line(el("strong", m.name, unread ? "ib-unread" : ""), when(m)),
        el("span", (m.user ? "You · " : "") + excerpt(m, 180), "ib-snippet"),
        ...(needs || pending ? [el("span", needs ? "Needs input" : "Handled", "ib-state")] : []),
      );
      const tile = el("div", null, "ib-thread-tile");
      tile.dataset.id = m.id;
      tile.append(row, group(...tags.badges(m, filterTag)));
      list.append(tile);
    }
    if (!page.messages.length)
      list.append(
        el(
          "div",
          pending ? "No questions need input." : "No threads here yet. Add a chat in Inbox settings.",
          "ib-empty",
        ),
      );
    if (page.next && pending && !opened && listDepth === 1) {
      expandHistory(version, () => {
        listDepth = Infinity;
        return true;
      });
    }
    if (page.next && !pending)
      list.prepend(
        button("Older threads", () => {
          listDepth++;
          return load();
        }),
      );
    layout.dataset.open = !!opened;
    list.dataset.view = JSON.stringify([config.inbox, pending, filter]);
    if (opened) {
      pairedPage = {thread, detail, messages:opened.messages};
      detail.addEventListener("scroll", pairedReader.check, {passive:true});
      detail.dataset.view = thread;
      threadDepth = opened.loaded;
      top.prepend(button("‹ Back", back, "ib-back"));
      if (opened.next)
        detail.append(
          button("Earlier messages", () => {
            threadDepth++;
            return load();
          }),
        );
      if (!opened.messages.some(m => m.id === active)) active = opened.messages[0]?.id;
      outbox.reconcile(opened.messages);
      for (const m of timeline(opened.messages)) detail.append(message(m, opened.messages));
      detail.append(...outbox.rows());
    } else detail.append(el("div", "Select a thread to read and reply.", "ib-empty"));
    layout.append(list, detail);
  }
  let profileRevision, scope,
    refreshing = false;
  function checkScope(inbox) {
    const changed = scope && scope !== inbox;
    scope = inbox;
    if (!changed) return false;
    generation++;
    refreshing = false;
    window.gentUI?.checking("inbox", false);
    drafts.clear();
    listPosition = null;
    desktop?.clearCache();
    if (mobile) outbox.clear();
    if (mobile) { pairedReader.reset(); pairedPage = null; pairedReactions.clear(); }
    profileRevision = deletionCursor = undefined;
    window.gentIcons?.setProfiles([]);
    window.gentOwner?.clear();
    updateEditor = config = directory = active = activeMessage = thread = selectedChat = selectedTag = null;
    filter = "";
    manageTags = pending = false;
    view = "list";
    root.replaceChildren();
    queue.length = 0;
    dismiss();
    window.gentCenter?.overview({ inbox });
    return true;
  }
  // Combine receipts that arrive in a burst. Only refresh the current
  // activity view. A late write must never navigate back over another page.
  let nextRefresh, refreshGeneration, overviewRead;
  function refreshOverview() {
    if (!desktop) return;
    return overviewRead ??= call("revision").then(info => {
      if (info.inbox === scope) return desktop.sync(info);
    }).catch(() => {
      // Keep the last good snapshot. The next poll retries the read.
    }).finally(() => { overviewRead = null; });
  }
  function refreshActivity() {
    refreshGeneration = generation;
    nextRefresh ??= new Promise(resolve => setTimeout(resolve, 24)).then(() => {
      nextRefresh = null;
      // A newer navigation or read already covers the write. Starting a
      // second read here would discard the first one's peer edits.
      const page = generation === refreshGeneration && !root.hidden && view === "list" ? load() : null;
      // Refresh badges alongside the page after a write, even when the
      // Inbox is already visible. Keep both reads off the click path.
      return Promise.all([page, refreshOverview()]);
    });
    return nextRefresh;
  }
  async function readSettings() {
    const next = await call("settings");
    // Keep reserved feed names out of the shared-tag UI without
    // changing saved subscriptions on an unrelated edit.
    for (const name of Object.keys(next.tags))
      if (tags.isAll(name)) delete next.tags[name];
    return next;
  }
  async function previewSettings() {
    if (config) return config;
    const initial = await readSettings();
    // Tags and the feed must see the same settings on the very first
    // paint. Never replace a newer foreground read or cross accounts.
    if (scope === initial.inbox) config ??= initial;
    return config || initial;
  }
  async function load() {
    if (view !== "settings") updateEditor = null;
    if (error.dataset.refresh) {
      delete error.dataset.refresh;
      error.textContent = "";
    }
    const version = ++generation;
    const valid = () => version === generation;
    refreshing = true;
    window.gentUI?.checking("inbox", true);
    const panel = el("div"),
      action = button(view === "settings" ? "Back to inbox" : "Inbox settings", () => {
        window.gentHistory?.record();
        view = view === "settings" ? "list" : "settings";
        manageTags = false;
        return load();
      });
    const header = line(el("h1", view === "settings" ? "Inbox settings" : "Inbox"), action);
    header.className = "page-head";
    try {
      const activity = desktop && view === "list";
      const cachedSettings = desktop && view === "settings" && config && directory;
      if (activity) desktop.preview(config);
      if (desktop && view === "settings") {
        desktop.clearPrivateEntry();
        desktop.cancelSearch();
        window.gentCenter.layout();
        root.classList.remove("activity");
        if (cachedSettings) {
          const cached = el("div");
          settings(cached);
          root.replaceChildren(header, error, cached);
        } else {
          root.replaceChildren(header, error, muted("Loading Inbox settings…"));
          window.gentCenter.drawSide();
        }
      }
      // A single action may switch tabs and choose a filter. Only the
      // last view in that event needs to issue any supervisor requests.
      await Promise.resolve();
      if (!valid()) return;
      // Feed and settings are independent reads. Directory names are only
      // needed when entering settings or when the enrollment list changes.
      const nextSettings = readSettings();
      const [next, data, rows] = await Promise.all([
        nextSettings,
        activity ? desktop.fetchPage(nextSettings) : null,
        view === "settings" || (activity && !directory) ? send("directory") : null,
      ]);
      if (!valid()) return;
      if (checkScope(next.inbox)) return load();
      if (
        cachedSettings &&
        (editingSettings ||
          (next.catch_all === config.catch_all &&
            next.incomplete === config.incomplete &&
            JSON.stringify([next.tags, next.tag_versions, next.chats, rows]) ===
              JSON.stringify([config.tags, config.tag_versions, config.chats, directory])))
      ) {
        // Keep the mounted controls and their focus on an unchanged response.
        if (!editingSettings) config.revision = next.revision;
        void refreshHosts().catch(fail);
        return;
      }
      const refreshDirectory =
        activity && !rows && JSON.stringify(config?.chats) !== JSON.stringify(next.chats);
      const updated = refreshDirectory ? await send("directory") : rows;
      if (!valid()) return;
      if (updated) {
        directory = updated;
        window.gentIcons?.setProfiles(updated);
      }
      config = next;
      if (filter && !Object.hasOwn(config.tags, filter) &&
          !Object.values(config.chats).some((c) => c.chat_tag?.name === filter)) filter = "";
      if (config.incomplete)
        panel.append(
          el(
            "p",
            "This node ran out of Inbox storage. Some messages may be missing. Check another inbox host.",
            "error",
          ),
        );
      if (activity) {
        await desktop.load(config, data, directory);
        if (data[0].next) expandHistory(version, desktop.expandQuestions);
        return;
      }
      root.classList.remove("activity");
      if (view === "settings") settings(panel);
      else await messages(panel, version);
      if (version !== generation) return;
      const scroll = root.scrollTop;
      const positions = [];
      for (const box of panel.querySelectorAll(".ib-list, .ib-thread")) {
        const previous = root.querySelector("." + box.className);
        if (!box.dataset.view) continue;
        const same = previous?.dataset.view === box.dataset.view;
        // On a narrow screen the list has no layout while its thread is open.
        // Keep its last visible anchor until the reader returns.
        if (box.classList.contains("ib-list")) {
          if (!same) listPosition = null;
          else if (previous.clientHeight) listPosition = readingPosition(previous);
          positions.push([box, listPosition]);
        } else positions.push([box, same ? readingPosition(previous) : null]);
      }
      const focused = root.contains(document.activeElement)
        ? Array.from(root.querySelectorAll("input,textarea,select")).indexOf(document.activeElement)
        : -1;
      const caret = document.activeElement?.selectionStart;
      root.replaceChildren(header, error, panel);
      if (view === "settings") void refreshHosts().catch(fail);
      for (const [box, position] of positions) placeReader(box, position);
      const control = root.querySelectorAll("input,textarea,select")[focused];
      if (control) {
        control.focus({ preventScroll: true });
        if (caret != null && control.selectionStart != null) control.setSelectionRange(caret, caret);
      }
      root.scrollTop = scroll;
      if (mobile && thread) pairedReader.check();
    } catch (e) {
      if (version !== generation) return;
      if (!root.contains(error)) root.replaceChildren(header, error);
      root.querySelector(".feed-empty.muted")?.remove();
      error.dataset.refresh = "true";
      fail(e);
    } finally {
      if (valid()) {
        refreshing = false;
        window.gentUI?.checking("inbox", false);
        checkChanges();
      }
    }
  }
  // Background surfaces can truncate or show on a lock screen. Keep actions
  // in the focused presenter and keep preview text out of click metadata.
  function previewLine(value, limit) {
    const text = value.replace(/[\p{Cc}\p{Bidi_Control}\s]+/gu, " ").trim();
    const chars = Array.from(text);
    return chars.length <= limit ? text : chars.slice(0, limit - 1).join("").trimEnd() + "…";
  }
  function previewText(text, limit) {
    try {
      // The paired web client has no Markdown runtime. Also collapse
      // literal URLs in code or malformed Markdown on both surfaces.
      const plain = desktop ? desktop.plainText(text) : text
        .replace(/\|\|[\s\S]*?\|\|/g, "[spoiler]")
        .replace(/!?\[([^\]\n]*)\]\(<?https?:\/\/\S+\)/gi, "$1");
      return previewLine(plain.replace(/(?:https?:\/\/|www\.)\S+/gi, "Link"), limit);
    } catch {
      return "Open Gent to review the message.";
    }
  }
  const excerpt = (m, limit) => m.secret_entry ? "Gent Secrets" : previewText(m.text, limit);
  const senderName = m => previewLine(m.chat_tag ? "#" + m.chat_tag : m.name, 56) || "Gent Inbox";
  function notification(m) {
    if (m.secret_entry) return { title: "Gent Secrets", body: "Open Gent Desktop to review a private request." };
    const sender = senderName(m);
    const kind = m.needs_input ? "Needs input" : m.reply_to ? "Reply" : "Update";
    const text = excerpt(m, 200);
    const question = m.needs_input && !m.resolution && m.fields.length === 1 && previewText(m.fields[0].label, 200);
    const body = question && question !== text ? previewLine(text + " · " + question, 200) : text;
    return { title: sender + " · " + kind, body: body || "Open Gent to review the message." };
  }
  const queue = [],
    memoryCursor = new Map();
  let banner,
    polling = false,
    desktopVisible = false,
    selectTab;
  const focused = () => !document.hidden && (mobile || desktopVisible) && document.hasFocus();
  function dismiss() {
    banner?.remove();
    banner = null;
    if (queue.length) show(queue.shift());
  }
  function show(m) {
    if (banner) {
      queue.push(m);
      return;
    }
    const card = el("aside", null, "ib-alert");
    banner = card;
    card.dataset.messageId = m.id;
    card.dataset.thread = m.thread;
    card.setAttribute("role", "status");
    const notice = notification(m);
    const label = m.chat_tag && m.needs_input ? "#" + m.chat_tag + " · " + m.name : m.name;
    const sender = el("strong", m.secret_entry ? notice.title : m.needs_input ? previewLine(label, 64) : senderName(m)),
      question = el("p", notice.body),
      buttons = group();
    card.append(sender, question);
    const f = m.fields[0];
    const complete = !m.secret_entry && m.needs_input && !m.resolution && m.fields.length === 1 && f.kind === "yes_no" &&
      sender.textContent === label && notice.body === (f.label === m.text ? m.text : m.text + " · " + f.label);
    card.append(buttons);
    document.body.append(card);
    const visible = () => {
      const r = card.getBoundingClientRect();
      return (
        card.isConnected &&
        complete &&
        [sender, question].every(node => node.scrollHeight <= node.clientHeight && node.scrollWidth <= node.clientWidth) &&
        focused() &&
        r.top >= 0 &&
        r.bottom <= innerHeight &&
        r.left >= 0 &&
        r.right <= innerWidth &&
        card.scrollHeight <= card.clientHeight &&
        card.scrollWidth <= card.clientWidth
      );
    };
    const review = async () => {
      dismiss();
      selectTab?.();
      await open(m, true);
    };
    if (visible()) {
      quick(m, buttons, async (v) => {
        if (!visible()) return review();
        const check = () => call("list", { thread: m.thread });
        const latest = await outbox.checkQuestion(m, check);
        if (!latest || card !== banner) return;
        if (!latest.messages.some((a) => a.id === m.id && a.needs_input) || !visible()) return review();
        try {
          submit(m, "choice", v, true);
        } catch (e) {
          await review();
          throw e;
        }
      });
      if (!visible()) buttons.replaceChildren();
    }
    buttons.append(button("Open", review), button("Dismiss", dismiss));
    if (!visible()) buttons.replaceChildren(button("Open", review), button("Dismiss", dismiss));
    const hide = () => {
      if (card === banner) {
        buttons.replaceChildren(button("Open", review), button("Dismiss", dismiss));
      }
    };
    window.addEventListener("blur", hide, { once: true });
    document.addEventListener("visibilitychange", hide, { once: true });
  }
  async function alertItem(m) {
    if (focused()) return show(m);
    if (!mobile) {
      try {
        await send({ notice: { message_id: m.id, ...notification(m) } });
        return;
      } catch {
        /* use the presenter */
      }
    } else if ("Notification" in window && Notification.permission === "granted") {
      try {
        const registration = await navigator.serviceWorker.getRegistration();
        if (!registration?.active) throw Error("Alerts offline");
        const preview = await previews().catch(() => false);
        const { title, body } = preview ? notification(m) :
          { title: "Gent Inbox", body: "Open Gent to review a new message." };
        await registration.showNotification(title, {
          body,
          tag: m.id,
          data: { thread: m.thread, id: m.id },
        });
        return;
      } catch {
        /* no OS notification surface */
      }
    }
    show(m);
  }
  async function changes({ revision, inbox }) {
    const key = "gent-alerts-" + inbox;
    let cursor = 0;
    if (!mobile) {
      if (!memoryCursor.has(key)) memoryCursor.set(key, (await send({ desktop_cursor: { inbox } })).previous);
      cursor = memoryCursor.get(key);
    } else {
      try {
        cursor = Number(localStorage.getItem(key) || 0);
      } catch {
        cursor = memoryCursor.get(key) || 0;
      }
    }
    if (cursor >= revision) return;
    let next = null,
      fresh = [];
    do {
      const page = await call("list", { after: next });
      fresh.push(...page.messages.filter((m) => m.seq > cursor && m.seq <= revision && m.notify && !m.read));
      next = page.next;
    } while (next && next > cursor);
    if (!mobile) {
      // Multiple presenters can share a profile. Only the one advancing the
      // cursor may show each alert. A dismissal never marks a question read.
      cursor = (await send({ desktop_cursor: { inbox, through: revision } })).previous;
      memoryCursor.set(key, Math.max(revision, cursor));
    } else {
      try {
        localStorage.setItem(key, String(revision));
      } catch {
        memoryCursor.set(key, revision);
      }
    }
    const visible = fresh.length && desktop ? desktop.visiblePosts() : null;
    for (const m of fresh.reverse()) {
      if (m.seq <= cursor || outbox.answering(m.id) || (visible?.has(m.id) && !m.needs_input && !m.question && !m.secret_entry)) continue;
      await alertItem(m);
    }
  }
  let deletionCursor;
  function clearAlerts(ids) {
    for (let i = queue.length - 1; i >= 0; i--)
      if (ids.has(queue[i].id)) queue.splice(i, 1);
    if (ids.has(banner?.dataset.messageId)) dismiss();
  }
  function forgetMessages(ids) {
    clearAlerts(ids);
    for (const id of ids) drafts.delete(id);
    if (ids.has(active)) active = null;
    desktop?.forgetMessages(ids);
    if (mobile) outbox.forget(ids);
  }
  async function checkDeletions(info) {
    const target = info.deleted_through || 0;
    // A fresh window has no queued alerts or cached history yet.
    if (deletionCursor == null || deletionCursor > target) deletionCursor = target;
    while (deletionCursor < target) {
      const page = await call("deletions", { after: deletionCursor });
      if (page.inbox !== info.inbox || scope !== info.inbox || page.through <= deletionCursor) return;
      forgetMessages(new Set(page.ids));
      deletionCursor = page.through;
    }
  }
  function entryExpired(m) {
    const card = m.secret_entry;
    return (card?.state === "pending" || card?.receipt === "waiting") && card.expires_at * 1000 <= Date.now();
  }
  // A burst during an outstanding read needs just one more revision check.
  // A late result cannot clear a newer hint or replace the selected view.
  let dirty = false;
  function checkChanges() {
    if (dirty && !polling && !refreshing) void poll();
  }
  async function poll() {
    if (polling || (!token && mobile) || (!mobile && !window.gent)) return;
    if (!refreshing) dirty = false;
    polling = true;
    try {
      const info = await call("revision");
      checkScope(info.inbox);
      if (desktop && desktopVisible) void window.gentOwner.refresh(info, call);
      await checkDeletions(info);
      const expired = desktop ? desktop.expired() : pairedPage?.messages.some(entryExpired);
      if (desktop) void desktop.sync(info);
      const needsPage = () => view === "list" && !root.hidden &&
        (expired || outbox.needsRefresh() || error.dataset.refresh || config?.revision !== info.revision ||
         (config?.handling_revision !== info.handling_revision && !desktop?.savingHandling()) ||
         config?.reaction_revision !== info.reaction_revision) && !refreshing;
      // Render incoming room posts before deciding whether an alert is
      // redundant. Background alerts never wait for the activity feed.
      const presented = desktop?.inRoom() && needsPage();
      if (presented) await load();
      if (navigator.locks) await navigator.locks.request("gent-inbox-alerts", () => changes(info));
      else await changes(info);
      // Avatar refreshes must never hold up an alert or invalidate an open draft.
      if (desktop && desktopVisible && info.profile_revision && profileRevision !== info.profile_revision) {
        const rows = await send("directory");
        if (scope !== info.inbox) return;
        directory = rows;
        window.gentIcons.setProfiles(rows);
        profileRevision = info.profile_revision;
      }
      if (view === "settings" && (mobile || desktopVisible)) await refreshHosts();
      if (!presented && needsPage()) await load();
    } catch (e) {
      if (!root.hidden && !config) fail(e);
    } finally {
      polling = false;
      checkChanges();
    }
  }
  function start() {
    if (mobile) {
      const disconnect = document.getElementById("disconnect");
      disconnect.hidden = false;
      disconnect.onclick = () => {
        sessionStorage.removeItem("gent-inbox");
        location.reload();
      };
      if ("serviceWorker" in navigator) {
        navigator.serviceWorker.register("/alerts.js").catch(() => {});
        navigator.serviceWorker.addEventListener("message", (event) => {
          if (event.data?.thread) open(event.data).catch(fail);
        });
      }
      if ("Notification" in window && Notification.permission === "default") {
        const enable = button("Enable alerts", async () => {
          await Notification.requestPermission();
          enable.remove();
        });
        disconnect.before(enable);
      }
      load();
    }
    setInterval(poll, 2500);
    window.addEventListener("focus", poll);
  }
  const desktop = mobile
    ? null
    : window.gentActivity({
        root,
        el,
        error,
        call,
        send,
        submit,
        group,
        button,
        selectable,
        when,
        timeline, byTime, questionHeading,
        readingPosition,
        placeReader,
        status,
        entryExpired,
        pageThrough,
        questionPage,
        previewSettings,
        directory: () => directory,
        draftFor,
        forgetMessages,
        clearAlerts,
        confirmDelete,
        excerpt,
        uuid,
        fail,
        quick,
        composer, replyContext,
        tagsFor,
        tags,
        focused,
        paintFlag, messageFlags, reactions, trackReading, visibleBodies, atEnd, saveReads,
        reload: () => {
          view = "list";
          return load();
        },
        configure,
        editor: () => (view === "settings" ? (manageTags ? "Tags" : "Inbox settings") : null),
        scope: () => scope,
        config: () => config,
        refresh: refreshActivity,
        restoreDraft,
      });
  const outbox = desktop?.outbox || window.gentOutbox(
    {root, el, button, group, uuid, fail, refresh:refreshActivity}, {
      container: () => pairedPage?.detail,
      visible: m => thread === m.thread,
      rowFor(j) {
        const row = el("article");
        const heading = line(el("strong", "You"), when({at:Date.now() / 1000}));
        row.append(heading, el("p", j.preview, "ib-message"));
        for (const file of j.attachments) row.append(el("p", file.name));
        return {row, body:row, heading};
      },
      edit(m, d) {
        if (active !== m.id) throw Error("Select the original message first.");
        restoreDraft(m.id, d);
        replaceComposer(m);
      },
    });
  if (mobile) {
    token = sessionStorage.getItem("gent-inbox");
    if (token) start();
    else login();
  } else start();
  function configure(chat, manage = false, tag) {
    window.gentHistory?.record();
    selectedChat = chat;
    selectedTag = tag;
    manageTags = manage;
    view = "settings";
    selectTab?.();
    window.gentCenter?.overlayOff();
    load();
  }
  return {
    load,
    leave() {
      generation++;
      refreshing = false;
      desktop.leave();
      window.gentUI.checking("inbox", false);
    },
    desktop,
    receive,
    configure,
    snapshot: () => ({ view, selectedChat, selectedTag, manageTags, activity: desktop.snapshot() }),
    restore(saved) {
      view = saved.view;
      selectedChat = saved.selectedChat;
      selectedTag = saved.selectedTag;
      manageTags = saved.manageTags;
      desktop.restore(saved.activity);
      void load();
    },
    visibility: (visible, select) => {
      desktopVisible = visible;
      if (!visible) { desktop?.clearPrivateEntry(); desktop?.idle(); }
      selectTab = select;
      if (visible && desktop) poll();
    },
  };
})();
