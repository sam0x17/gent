// Shared by Desktop and the paired Inbox. Hashtags are local filters.
// No message text, tag names or colors are interpreted as markup.
window.gentInboxTags = ({ el, button, labeled, line, group, select, call, fail, state, directory, bindTag, deleted }) => {
  const label = (name) => "#" + name;
  const enabled = (c) => (c?.chat_tag ? !c.chat_tag.disabled : !!c?.tags?.length);
  const color = (name) => state()?.tags[name]?.color || "blue";
  const slug = (s) =>
    s
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .slice(0, 64)
      .replace(/^-|-$/g, "");
  const chatFor = (name) => Object.entries(state()?.chats || {}).find(([, c]) => c.chat_tag?.name === name);
  const valid = (name) => /^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(name) && name.length <= 64;
  const hint = (s) => el("p", s, "muted");
  function token(name, tone, action, inline = false) {
    const node = action ? button(label(name), action) : el("span", label(name));
    node.className = inline ? "ib-inline" : "ib-token";
    node.dataset.color = tone || "blue";
    return node;
  }
  function link(name, filter, chat, inline = false) {
    const tone = chat ? state().chats[chat].chat_tag.color : color(name);
    const node = token(name, tone, () => filter(name, chat), inline);
    bindTag?.(node, name, chat);
    return node;
  }
  function badges(m, filter) {
    const result = [],
      tag = state().chats[m.chat]?.chat_tag;
    if (tag) result.push(link(tag.name, filter, m.chat));
    for (const name of m.tags)
      if (Object.hasOwn(state().tags, name)) result.push(link(name, filter));
    return result;
  }
  function text(value, filter) {
    const result = document.createDocumentFragment();
    let pos = 0;
    for (const match of value.matchAll(
      /(^|[^\p{L}\p{N}_/#?=&%-])#([a-z0-9]+(?:-[a-z0-9]+)*)(?![\p{L}\p{N}_-])/gu,
    )) {
      const name = match[2],
        start = match.index + match[1].length;
      const chat = chatFor(name);
      if (name.length > 64 || (!chat && !Object.hasOwn(state()?.tags || {}, name))) continue;
      result.append(value.slice(pos, start), link(name, filter, chat?.[0], true));
      pos = start + name.length + 1;
    }
    result.append(value.slice(pos));
    return result;
  }

  function deletion(name, chat) {
    const cfg = state();
    const expected = cfg?.tag_versions?.[name];
    if (!expected || name === "general") return;
    if (chat ? cfg.chats[chat]?.chat_tag?.name !== name : !Object.hasOwn(cfg.tags, name)) return;
    const title = chat ? "Delete chat tag" : "Delete tag";
    return {
      title: title + "…",
      destructive: true,
      run() {
        const dialog = el("dialog", null, "ib-delete");
        dialog.setAttribute("aria-labelledby", "ib-delete-title");
        dialog.setAttribute("aria-describedby", "ib-delete-detail");
        const heading = el("h2", "Delete " + label(name) + "?");
        heading.id = "ib-delete-title";
        const source = chat && directory()?.find((c) => c.id === chat);
        const detail = el("p", chat
          ? "This disconnects the chat from Inbox and clears its Inbox settings. The chat stays registered in Gent. You can still reply to existing threads."
          : "This removes the shared tag from all messages and automatic chat settings across your account. Messages and chats are kept.");
        detail.id = "ib-delete-detail";
        dialog.append(heading);
        if (chat) dialog.append(hint([source?.name, source?.node, chat.slice(0, 8)].filter(Boolean).join(" · ")));
        dialog.append(detail);
        if (chat && cfg.catch_all) dialog.append(hint("Catch all questions will still include this chat."));
        const cancel = button("Cancel", () => dialog.close());
        const remove = button(title, async () => {
          cancel.disabled = true;
          dialog.oncancel = (event) => event.preventDefault();
          try {
            await call("delete_tag", { name, chat: chat || null, expected });
            if (state()?.inbox === cfg.inbox) await deleted(name, chat, expected);
          } finally {
            dialog.close();
          }
        }, "ib-destructive");
        cancel.autofocus = true;
        dialog.append(group(cancel, remove));
        dialog.onclose = () => dialog.remove();
        document.body.append(dialog);
        dialog.showModal();
        cancel.focus();
      },
    };
  }

  let nextId = 0;
  function multi(title, placeholder, items, choose) {
    const root = el("div", null, "ib-multi"),
      input = el("input"),
      chips = el("div", null, "ib-chips");
    const list = el("div", null, "ib-options");
    list.hidden = true;
    list.id = "ib-options-" + ++nextId;
    list.setAttribute("role", "listbox");
    list.setAttribute("aria-label", title);
    list.setAttribute("aria-multiselectable", "true");
    input.type = "search";
    input.autocomplete = "off";
    input.placeholder = placeholder;
    input.setAttribute("aria-label", title);
    input.setAttribute("role", "combobox");
    input.setAttribute("aria-controls", list.id);
    input.setAttribute("aria-autocomplete", "list");
    input.setAttribute("aria-expanded", "false");
    let index = -1,
      shown = [],
      busy = false;
    function close() {
      list.hidden = true;
      input.setAttribute("aria-expanded", "false");
      input.removeAttribute("aria-activedescendant");
      index = -1;
    }
    function highlight(i) {
      list.querySelector(".current")?.classList.remove("current");
      index = i;
      const item = list.children[i];
      if (!shown[i] || !item) return input.removeAttribute("aria-activedescendant");
      item.classList.add("current");
      input.setAttribute("aria-activedescendant", item.id);
      item.scrollIntoView({ block: "nearest" });
    }
    async function toggle(item, removing) {
      if (busy) return;
      busy = true;
      try {
        await choose(item, removing);
        input.value = "";
        render();
        input.focus({ preventScroll: true });
        close();
      } catch (e) {
        fail(e);
      } finally {
        busy = false;
      }
    }
    function open() {
      const q = input.value.trim().replace(/^#/, "").toLowerCase();
      shown = items().filter((item) =>
        [item.name, item.hint, item.search].join(" ").toLowerCase().includes(q),
      );
      list.replaceChildren();
      for (const [i, item] of shown.entries()) {
        const opt = el("div");
        opt.setAttribute("role", "option");
        opt.setAttribute("aria-selected", String(item.active));
        opt.id = list.id + "-" + i;
        const words = el("div");
        words.append(el("strong", item.name));
        if (item.hint) words.append(el("small", item.hint));
        opt.append(el("span", item.active ? "✓" : "+"), words);
        opt.onmousedown = (e) => e.preventDefault();
        opt.onclick = () => toggle(item, item.active);
        list.append(opt);
      }
      if (!shown.length) list.append(hint("No matches"));
      list.hidden = false;
      input.setAttribute("aria-expanded", "true");
      highlight(q && shown.length ? 0 : -1);
    }
    function render() {
      chips.replaceChildren();
      for (const item of items().filter((it) => it.active)) {
        const tag = el("span", null, "ib-pick");
        tag.dataset.color = item.color;
        const main = token(item.tag, item.color, item.edit);
        main.title = item.hint || item.name;
        bindTag?.(main, item.tag, item.id, item.edit ? () => main.click() : null,
          item.id ? null : { title: item.edit ? "Remove from chat" : "Remove from message", run: () => toggle(item, true) });
        if (item.id) main.setAttribute("aria-pressed", String(!!item.selected));
        if (!item.edit && bindTag) main.tabIndex = 0;
        const remove = button("×", () => toggle(item, true));
        remove.setAttribute("aria-label", "Remove #" + item.tag);
        tag.append(main, remove);
        chips.append(tag);
      }
    }
    input.oninput = input.onclick = input.onfocus = open;
    input.onkeydown = (e) => {
      if (e.key === "Escape") {
        close();
        e.preventDefault();
      } else if (["ArrowDown", "ArrowUp"].includes(e.key)) {
        e.preventDefault();
        if (list.hidden) open();
        if (shown.length)
          highlight(
            index < 0
              ? e.key === "ArrowDown"
                ? 0
                : shown.length - 1
              : (index + (e.key === "ArrowDown" ? 1 : -1) + shown.length) % shown.length,
          );
      } else if (e.key === "Enter" && !list.hidden && shown[index]) {
        e.preventDefault();
        toggle(shown[index], shown[index].active);
      }
    };
    root.onfocusout = (e) => {
      if (!root.contains(e.relatedTarget)) close();
    };
    root.append(chips, input, list);
    render();
    return { root, input, render, close };
  }

  function sharedPicker(selected, edit) {
    const items = () =>
      Object.entries(state().tags).map(([name, tag]) => ({
        name: label(name),
        tag: name,
        hint: tag.description,
        color: color(name),
        active: selected.has(name),
        edit: edit && (() => edit(name)),
      }));
    return multi("Shared tags", "Add a shared tag…", items, (item, remove) => {
      if (remove) selected.delete(item.tag);
      else if (selected.size < 16) selected.add(item.tag);
      else throw Error("Choose up to 16 shared tags.");
    });
  }
  function tagFields(title, initial, tone, locked = false) {
    const input = el("input"),
      row = el("div", null, "ib-name"),
      swatches = group();
    row.append(el("span", "#"), input);
    input.maxLength = 64;
    input.value = initial;
    input.readOnly = locked;
    input.setAttribute("aria-label", title);
    input.autocomplete = "off";
    input.placeholder = "release-notes";
    input.oninput = () => {
      input.value = input.value.toLowerCase().replace(/^#/, "").replace(/\s+/g, "-");
    };
    const preview = el("div", null, "ib-preview");
    function paint() {
      preview.replaceChildren(token(input.value || "tag", tone));
      for (const b of swatches.children) {
        b.setAttribute("aria-pressed", String(b.dataset.color === tone));
        b.textContent = b.dataset.color === tone ? "✓" : "";
      }
    }
    input.addEventListener("input", paint);
    swatches.className = "ib-swatches";
    swatches.setAttribute("role", "group");
    swatches.setAttribute("aria-label", "Tag color");
    for (const c of state().colors) {
      const b = button("", () => {
        tone = c;
        paint();
      });
      b.dataset.color = c;
      b.title = c;
      b.setAttribute("aria-label", c);
      swatches.append(b);
    }
    paint();
    return {
      nodes: [line(el("h2", title), preview), row, swatches],
      input,
      value() {
        if (!valid(input.value)) {
          input.focus();
          throw Error(
            "Use lowercase letters, digits and single dashes. Start and end with a letter or digit.",
          );
        }
        return { name: input.value, color: tone };
      },
    };
  }

  function hosts(node, data) {
    const names = (list) => list.map((h) => h.name).join(", ");
    node.replaceChildren();
    if (!data.replicas) return node.append(hint("Inbox copies · " + names(data.hosts)));
    const best = data.hosts[0]?.availability;
    node.append(
      el("strong", best === "always" ? "Always-connected hosts" : "Fallback hosts"),
      el("span", names(data.hosts)),
    );
    if (data.checking) node.append(hint("Checking for always-connected hosts…"));
    if (data.replicas.length) node.append(el("span", "Other copies · " + names(data.replicas), "muted"));
  }

  function settings(panel, directory, selected, manage, selectedTag, onSelect) {
    const cfg = state();
    const connected = el("div", null, "card ib-connected"),
      edit = el("div", null, "ib-settings"),
      feedback = el("div", null, "ib-saved"),
      drafts = new Map();
    feedback.setAttribute("role", "status");
    const sorted = directory.slice().sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
    const chat = (id) => sorted.find((a) => a.id === id);
    const active = () => sorted.filter((c) => enabled(cfg.chats[c.id]));
    const unique = (c) => {
      const base = slug(c.name) || "chat";
      return Object.hasOwn(cfg.tags, base) || chatFor(base)
        ? base.slice(0, 51).replace(/-$/, "") + "-" + c.id.slice(0, 8)
        : base;
    };
    async function save(c, enrollment) {
      const result = await call("chat", { chat: c.id, enrollment });
      const prev = cfg.chats[c.id]?.chat_tag?.name;
      if (prev) delete cfg.tag_versions?.[prev];
      if (result.tag_version) cfg.tag_versions[enrollment.chat_tag.name] = result.tag_version;
      cfg.chats[c.id] = enrollment;
      drafts.delete(c.id);
      feedback.textContent = enrollment.chat_tag.disabled
        ? "Chat removed. Existing threads are still available."
        : "Chat saved.";
    }
    const choices = () =>
      sorted
        .map((c) => {
          const cur = cfg.chats[c.id];
          return {
            id: c.id,
            name: c.name,
            hint: [c.provider, c.node, c.id.slice(0, 8)].filter(Boolean).join(" · "),
            search: c.id,
            active: enabled(cur),
            selected: !manage && selected === c.id,
            tag: cur?.chat_tag?.name,
            color: cur?.chat_tag?.color,
            edit: () => {
              if (manage || selected !== c.id) window.gentHistory?.record();
              showChat(c.id);
            },
          };
        })
        .sort((a, b) => Number(b.active) - Number(a.active));
    const picker = multi(
      "Connected chats",
      "Search chats by name, node or ID…",
      choices,
      async (item, remove) => {
        const c = chat(item.id),
          old = cfg.chats[c.id];
        const tag = old?.chat_tag || { name: unique(c), color: "blue" };
        await save(c, {
          prompt: old?.prompt || "",
          tags: remove ? [] : old?.tags || [],
          chat_tag: { ...tag, disabled: remove },
        });
        showChat(remove ? active()[0]?.id : c.id);
      },
    );
    const buttonTags = button("Edit tags", () => {
      window.gentHistory?.record();
      if (manage) showChat(selected);
      else showTags();
    });
    connected.append(
      line(el("h2", "Connected chats"), buttonTags),
      picker.root,
      hint("Select a chat to add it. Click a hashtag to edit its settings."),
      feedback,
    );
    const placement = el("div", null, "ib-hosts");
    hosts(placement, cfg);
    panel.prepend(connected, edit);
    panel.append(placement);
    function switchMode(tags, name) {
      manage = tags;
      selectedTag = name;
      onSelect(selected, manage, name);
      picker.render();
      picker.close();
      buttonTags.textContent = tags ? "Done editing tags" : "Edit tags";
      edit.replaceChildren();
    }
    function showChat(id) {
      const c = chat(id);
      selected = c?.id;
      switchMode(false);
      if (!c) return;
      const old = cfg.chats[id],
        current = old?.chat_tag || { name: unique(c), color: "blue" };
      const identity = el("section", null, "card"),
        details = el("section", null, "card");
      let draft = drafts.get(id);
      if (!draft) {
        const fields = tagFields("Chat tag", current.name, current.color);
        const prompt = el("textarea");
        prompt.rows = 4;
        prompt.maxLength = 4096;
        prompt.value = old?.prompt || "";
        prompt.placeholder = cfg.default_prompt;
        draft = { fields, prompt, tags: new Set(old?.tags || []) };
        drafts.set(id, draft);
      }
      const { fields, prompt, tags } = draft;
      const shared = sharedPicker(tags, showTags);
      identity.append(
        ...fields.nodes,
        el("strong", c.name),
        hint([c.provider, c.node, c.id.slice(0, 8)].join(" · ")),
        hint("This tag follows the chat’s history. Its name in Gent stays the same."),
      );
      const remove = deletion(current.name, id);
      if (remove) identity.append(button(remove.title, remove.run, "ib-remove"));
      details.append(
        el("h2", "Automatic tags"),
        shared.root,
        hint("Added to every new post. The chat can add other shared tags to individual messages."),
        labeled("Instructions for this chat", prompt),
        button(
          enabled(old) ? "Save chat" : "Connect chat",
          async () => {
            await save(c, { chat_tag: fields.value(), prompt: prompt.value, tags: [...tags] });
            showChat(id);
          },
          "primary",
        ),
      );
      edit.append(identity, details);
    }
    function tagMenu() {
      const menu = el("section", null, "card");
      const add = button("+ New tag", () => showTags());
      menu.append(
        line(el("h2", "Shared tags"), add),
        hint("Chats can use any shared tag on a message, even when it isn’t automatic."),
      );
      for (const key of Object.keys(cfg.tags)) {
        const row = button("", () => showTags(key), "ib-tag-row");
        row.setAttribute("aria-current", String(key === selectedTag));
        bindTag?.(row, key, null, () => row.click());
        const count = active().filter((c) => cfg.chats[c.id].tags.includes(key)).length;
        row.append(token(key, color(key)), el("small", count + (count === 1 ? " chat" : " chats"), "muted"));
        menu.append(row);
      }
      return menu;
    }
    function showTags(name = "") {
      switchMode(true, name);
      const details = el("section", null, "card");
      const current = cfg.tags[name] || {};
      const fields = tagFields(name ? "Shared tag" : "New shared tag", name, current.color || "blue", !!name);
      const desc = el("textarea"),
        alerts = {};
      desc.rows = 2;
      desc.maxLength = 512;
      desc.value = current.description || "";
      desc.placeholder = "For example, service outages or degraded performance.";
      details.append(...fields.nodes, labeled("When to use this tag", desc));
      for (const [key, title] of [
        ["questions", "Questions"],
        ["replies", "Replies to you"],
        ["updates", "Updates"],
      ]) {
        const pref = select(
          [
            ["default", key === "updates" ? "Default · Quiet" : "Default · Notify"],
            ["notify", "Notify"],
            ["quiet", "Quiet"],
          ],
          current[key] || "default",
          title,
        );
        details.append(line(el("span", title), pref));
        alerts[key] = pref;
      }
      details.append(
        button(
          name ? "Save tag" : "Create tag",
          async () => {
            const { name: key, color: tone } = fields.value();
            if (!name && Object.hasOwn(cfg.tags, key))
              throw Error("This tag already exists. Select it to edit.");
            const settings = { description: desc.value, color: tone };
            for (const [k, control] of Object.entries(alerts)) settings[k] = control.value;
            const result = await call("tag", { name: key, settings });
            if (result.tag_version) cfg.tag_versions[key] = result.tag_version;
            cfg.tags[key] = settings;
            feedback.textContent = label(key) + " saved.";
            showTags(key);
          },
          "primary",
        ),
      );
      const remove = deletion(name);
      if (remove) {
        const save = details.lastElementChild;
        details.append(line(button(remove.title, remove.run, "ib-remove"), save));
      }
      edit.append(tagMenu(), details);
    }
    if (!selected || !chat(selected)) selected = active()[0]?.id;
    if (manage) showTags(selectedTag && Object.hasOwn(cfg.tags, selectedTag) ? selectedTag : "");
    else showChat(selected);
    return (name, id) => {
      if (!panel.isConnected) return;
      if (id) drafts.delete(id);
      else for (const draft of drafts.values()) draft.tags.delete(name);
      if (id && selected === id) selected = active()[0]?.id;
      if (manage) {
        if (selectedTag === name) showTags();
        else {
          edit.firstElementChild.replaceWith(tagMenu());
          picker.render();
          onSelect(selected, manage, selectedTag);
        }
      } else showChat(selected);
      feedback.textContent = label(name) + " deleted.";
    };
  }
  return { enabled, token, badges, text, settings, hosts, sharedPicker, color, deletion };
};
