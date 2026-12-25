// Only the trusted presenter handles clipboard writes. Copy the original
// Markdown, never an article's rendered tags, delivery metadata or controls.
window.gentMessageActions = (api, { scope, refresh }) => {
  async function copy(text) {
    // WebKit permits synchronous Copy during a user gesture even when the
    // async clipboard API is unavailable on the local application scheme.
    let copied = false;
    const write = (event) => {
      if (!event.clipboardData) return;
      event.clipboardData.setData("text/plain", text);
      event.preventDefault();
      copied = true;
    };
    document.addEventListener("copy", write);
    try {
      if (document.execCommand("copy") && copied) return;
    } finally {
      document.removeEventListener("copy", write);
    }
    if (!navigator.clipboard?.writeText) throw Error("Copy unavailable. Select the message text to copy it.");
    await navigator.clipboard.writeText(text);
  }

  function deletion(copies) {
    const m = copies[0], multiple = copies.length > 1;
    const inbox = scope();
    const ids = copies.map(item => item.id);
    const title = multiple ? "Delete " + copies.length + " copies" : "Delete message";
    const name = m.user ? "To " + copies.map(a => a.chat_tag ? "#" + a.chat_tag : a.name).join(", ") : m.name;
    const excerpt = Array.from(m.text.trim().replace(/\s+/gu, " "));
    const preview = excerpt.slice(0, 140).join("") + (excerpt.length > 140 ? "…" : "");
    return {
      title: title + "…",
      destructive: true,
      run: () => api.confirmDelete({
        title,
        heading: title + "?",
        summary: name + " · " + preview,
        detail: multiple
          ? "Remove these copies from your Inbox on all devices? Messages already sent to chats and their replies will stay in place."
          : "This removes the message from your Inbox on all devices. Replies are kept.",
        note: m.needs_input ? "This also clears the request for input without sending an answer."
          : m.user ? "Deleting from Inbox does not recall a sent message." : null,
        async remove() {
          if (scope() !== inbox) throw Error("Inbox changed. Review the message again.");
          await api.call("delete_messages", { inbox, message_ids: ids });
          if (scope() !== inbox) return;
          api.forgetMessages(new Set(ids));
          await refresh();
        },
      }),
    };
  }

  return function bind(node, copies, actions, trigger = node) {
    window.gentMenu.bind(node, () => {
      const m = copies[0];
      const items = actions();
      if (!m.read && !m.user) items.push({
        title: "Mark as read",
        run: () => api.call("read", { message_id: m.id }).then(refresh).catch(api.fail),
      });
      items.push({ title: "Copy as Markdown", run: () => copy(m.text).catch(api.fail) });
      if (copies.length === 1)
        items.push({ title: "Copy message ID", run: () => copy(m.id).catch(api.fail) });
      items.push(deletion(copies));
      return items;
    }, trigger);
  };
};
