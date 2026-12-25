// Desktop room routing and grouped receipts. Every recipient retains an
// independent exchange, including when copies arrive in different orders.
window.gentRooms = (api, { postTools, attachment, byTag, bindMessage }) => {
  const { el } = window.gentUI;
  const { avatar, icon } = window.gentIcons;
  function broadcast(copies, counts, expanded, selected) {
    const first = copies[0];
    const row = el("div", null, "post broadcast");
    const content = el("div", null, "post-content");
    const heading = el("div", null, "post-head");
    const delivered = copies.filter((m) => m.delivery === "delivered").length;
    const failed = copies.filter((m) => ["refused", "expired"].includes(m.delivery)).length;
    heading.append(el("strong", "You"), api.when(first),
      el("small", delivered + " of " + copies.length + " delivered"));
    if (failed) heading.append(el("small", failed + " failed", "attention"));
    const body = el("div", null, "post-text");
    body.append(api.tags.text(first.text, byTag));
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
        delivery.append(who, postTools(m, counts, delivery));
        details.append(delivery);
      }
    };
    details.ontoggle = renderRecipients;
    renderRecipients();
    content.append(details);
    body.tabIndex = 0;
    bindMessage(row, copies, () => [{
      title: "Show recipients",
      run: () => {
        details.open = true;
        summary.focus();
      },
    }], body);
    row.append(avatar(first.chat, true), content);
    return row;
  }
  // Only explicit, enabled assignments can receive a new room message.
  // History, catch-all and one-off tags on posts never add recipients.
  function describe(settings, query, agents) {
    if (!settings || (!query.tag && !query.chat)) return;
    const tag = query.chat ? settings.chats[query.chat]?.chat_tag?.name : query.tag;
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
      caption.append(el("strong", "Direct to " + r.to),
        el("span", [who?.name, who?.node].filter(Boolean).join(" · ")));
      caption.title = [r.to, who?.name, who?.node, r.chat].filter(Boolean).join(" · ");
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
  function append(rows, page, feed, counts, selected, article) {
    // Group only copies of the same owner submission, never matching text.
    // Each receipt keeps its own parent ID for replies and thread navigation.
    const groups = new Map();
    const timeline = [];
    const expanded = new Set([...feed.querySelectorAll(".deliveries[open]")].map(d => d.dataset.submission));
    for (const m of page.messages.slice().reverse()) {
      const batch = m.user && !m.reply_to && m.submission;
      if (batch && groups.has(batch)) groups.get(batch).push(m);
      else {
        const copies = [m];
        if (batch) groups.set(batch, copies);
        timeline.push(copies);
      }
    }
    for (const copies of timeline)
      rows.append(copies.length === 1 ? article(copies[0]) : broadcast(copies, counts, expanded, selected));
  }

  return { describe, audience, append };
};
