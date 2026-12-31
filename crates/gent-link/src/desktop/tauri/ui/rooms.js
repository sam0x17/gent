// Desktop room routing and grouped receipts. Every recipient retains an
// independent exchange, including when copies arrive in different orders.
window.gentRooms = (api, { postTools, attachment, byTag, bindMessage, format }) => {
  const { el } = window.gentUI;
  const { avatar, icon } = window.gentIcons;
  function broadcast(copies, expanded, selected) {
    const first = copies[0];
    const row = el("div", null, "post broadcast");
    row.dataset.id = first.id;
    const content = el("div", null, "post-content");
    const heading = el("div", null, "post-head");
    const delivered = copies.filter((m) => m.delivery === "delivered").length;
    const failed = copies.filter((m) => ["refused", "expired"].includes(m.delivery)).length;
    heading.append(window.gentOwner.label(), api.when(first),
      el("small", delivered + " of " + copies.length + " delivered"));
    const waiting = copies.filter(m => m.delivery === "at_node").length;
    if (waiting) heading.append(el("small", waiting + " awaiting chat acknowledgment"));
    if (failed) heading.append(el("small", failed + " failed", "attention"));
    const body = el("div", null, "post-text rich-text");
    body.dataset.messageText = first.id;
    body.append(format(first));
    content.append(heading, body);
    for (const file of first.attachments) content.append(attachment(file));
    const details = el("details", null, "deliveries");
    details.dataset.submission = first.submission;
    details.open = expanded.has(first.submission) || copies.some(m => m.id === selected);
    const summary = el("summary", "Recipients and replies");
    summary.append(el("span", copies.map(m => m.chat_tag ? "#" + m.chat_tag : m.name).join(", ")));
    details.append(summary);
    const renderRecipients = () => {
      if (!details.open || details.childElementCount > 1) return;
      for (const m of copies) {
        const delivery = el("article", null, "delivery");
        delivery.dataset.id = m.id;
        delivery.dataset.active = String(m.id === selected);
        delivery.setAttribute("aria-label", "To " + m.name);
        const who = el("div", null, "post-head");
        if (!m.chat_tag) who.append(el("strong", m.name));
        who.append(...api.tags.badges(m, byTag), el("small", api.status(m)));
        delivery.append(who, postTools(m, delivery));
        details.append(delivery);
      }
    };
    details.ontoggle = renderRecipients;
    renderRecipients();
    content.append(details);
    // A broadcast has a separate thread per recipient. Let the reader
    // choose which chat will receive their reply.
    const showRecipients = () => {
      details.open = true;
      summary.focus();
    };
    api.selectable(body, showRecipients, null);
    bindMessage(row, copies, () => [{ title: "Show recipients", run: showRecipients }], body);
    row.append(avatar(first.chat, true), content);
    return row;
  }
  function describe(settings, query, agents, selected) {
    if (!settings || (!query.tag && !query.chat)) return;
    const chat = query.chat;
    const profile = settings.chats[chat];
    const tag = chat ? profile?.chat_tag?.name : query.tag;
    // Chats addresses a registration, even before its first Inbox message.
    // A paused chat tag can continue that conversation without enrolling.
    if (chat && (selected || !api.tags.enabled(profile))) {
      const who = selected || api.directory()?.find(a => a.id === chat);
      if (!who || who.id !== chat || !settings.inbox) return;
      if (selected ? who.state !== "Registered" : !tag) return;
      const to = selected ? who.name : "#" + tag;
      return {
        direct: true, fromChats: !!selected, chat, who, to, tag, names: [to],
        id: "direct:" + chat,
        route: { chat, inbox: settings.inbox },
      };
    }
    // Only enabled assignments can receive a new shared room message.
    // History, catch-all and one-off tags never add recipients.
    if (!tag || tag === "general" || tag === "all-messages") return;
    const recipients = Object.keys(settings.chats).filter((id) => {
      const c = settings.chats[id];
      return api.tags.enabled(c) && (query.chat ? id === query.chat : c.tags.includes(tag));
    }).sort();
    const names = recipients.map((id) => {
      const name = settings.chats[id].chat_tag?.name;
      return name ? "#" + name : id;
    });
    const label = "#" + tag;
    const to = query.chat ? label : label + " · " + recipients.length +
      (recipients.length === 1 ? " chat" : " chats");
    return {
      id: "room:" + (query.chat || "#" + tag),
      route: { tag, expected: settings.tag_versions?.[tag], recipients },
      names,
      chat: query.chat,
      who: query.chat && agents.find((a) => a.id === query.chat),
      to,
    };
  }
  function audience(r) {
    const caption = el("div", null, "room-caption");
    caption.append(icon(r.chat ? "messages-square" : "users", 15));
    if (r.chat) {
      const who = r.who;
      const details = [who?.name !== r.to && who?.name, who?.node, who?.provider].filter(Boolean);
      caption.append(el("strong", "Direct to " + r.to), el("span", details.join(" · ")));
      if (r.fromChats) {
        if (r.tag) caption.append(api.button("Replies in #" + r.tag, () => byTag(r.tag, r.chat)));
        else caption.append(el("span", "Replies in Inbox"));
      }
      caption.title = [r.to, ...details, r.chat].join(" · ");
    } else {
      const list = el("details");
      const summary = el("summary", "Send to " + r.to);
      const members = el("span", r.names.join(", "));
      summary.append(members);
      list.append(summary, el("div", r.names.join(", ")));
      caption.append(list);
    }
    return caption;
  }
  // Keep live controls attached when unrelated receipts arrive. Bound the
  // cache to the current feed, and rebuild links if any tag changes.
  let rendered = new Map(), tagState;
  const targets = new Map();
  function clear() {
    rendered.clear();
    targets.clear();
    tagState = null;
  }
  function append(rows, messages, {feed, selected, article, config, parent, group, filtered, changed}) {
    const tags = JSON.stringify([config.inbox, config.tag_versions, filtered]);
    if (tags !== tagState) clear();
    tagState = tags;
    const next = new Map();
    targets.clear();
    // Group only copies of the same owner submission, never matching text.
    // Each receipt keeps its own parent ID, even with recipients collapsed.
    const groups = new Map();
    const timeline = [];
    const expanded = new Set([...feed.querySelectorAll(".deliveries[open]")].map(d => d.dataset.submission));
    for (const m of messages) {
      const batch = m.user && !m.reply_to && m.submission;
      if (batch && groups.has(batch)) groups.get(batch).push(m);
      else {
        const copies = [m];
        if (batch) groups.set(batch, copies);
        timeline.push(copies);
      }
    }
    let section;
    for (const copies of timeline) {
      const first = copies[0];
      const open = group ? group(first) : null;
      if (open != null && section !== open) {
        rows.push(api.questionHeading(open));
        section = open;
      }
      let entry = rendered.get(first.id);
      if (changed && first.id !== changed && entry) {
        next.set(first.id, entry);
        for (const copy of copies) targets.set(copy.id, entry.row);
        rows.push(entry.row);
        continue;
      }
      const original = first.reply_to && parent(first);
      const signature = JSON.stringify([
        copies.map(({read, reaction, ...content}) => content),
        original?.seq, original?.name, original?.user, original?.text?.slice(0, 512),
      ]);
      // Private controls are retired when settings detach the feed.
      // Rebuild them on return so they get a fresh native review.
      if (entry?.signature !== signature || (first.secret_entry && !entry.row.isConnected)) {
        const row = copies.length === 1 ? article(first, original) : broadcast(copies, expanded, selected);
        entry = { signature, row, first };
      } else if (copies.length === 1) {
        // A receipt must not replace a focused private field or selection.
        entry.first.read = first.read;
        entry.first.reaction = first.reaction;
        for (const node of entry.row.querySelectorAll('.message-flags [data-flag="read"], .reactions')) {
          if (node.getAttribute("aria-busy") !== "true") api.paintFlag(node, first[node.dataset.flag], false);
        }
        entry.row.dataset.active = String(first.id === selected);
      } else {
        for (const item of entry.row.querySelectorAll(".delivery"))
          item.dataset.active = String(item.dataset.id === selected);
      }
      next.set(first.id, entry);
      for (const copy of copies) targets.set(copy.id, entry.row);
      rows.push(entry.row);
    }
    rendered = next;
  }

  // Listeners can belong to an older, visually identical cached row.
  function savedFlag(id, flag, value) {
    const message = rendered.get(id)?.first;
    if (message) message[flag] = value;
  }
  return { describe, audience, append, clear, savedFlag, rowFor: id => targets.get(id) };
};
