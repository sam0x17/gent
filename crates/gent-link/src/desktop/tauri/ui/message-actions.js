// Refreshes rebuild the feed and side panel. Keep a range inside one
// unchanged message, even if a hashtag gained or lost its link.
window.gentMessageSelection = (container) => {
  const selection = getSelection();
  if (!selection || selection.isCollapsed || !container.contains(selection.anchorNode)) return;
  const node = selection.anchorNode;
  const body = (node.parentElement && node.nodeType === Node.TEXT_NODE ? node.parentElement : node)
    .closest?.("[data-message-text]");
  if (!body || !body.contains(selection.focusNode)) return;

  function offset(end, index) {
    const range = document.createRange();
    range.selectNodeContents(body);
    range.setEnd(end, index);
    return range.toString().length;
  }
  const anchor = offset(node, selection.anchorOffset);
  const focus = offset(selection.focusNode, selection.focusOffset);
  return () => {
    const next = [...container.querySelectorAll("[data-message-text]")]
      .find(item => item.dataset.messageText === body.dataset.messageText);
    if (!next || next.textContent !== body.textContent) return;
    function point(index) {
      const walker = document.createTreeWalker(next, NodeFilter.SHOW_TEXT);
      while (walker.nextNode()) {
        const text = walker.currentNode;
        if (index <= text.length) return [text, index];
        index -= text.length;
      }
      return [next, next.childNodes.length];
    }
    selection.setBaseAndExtent(...point(anchor), ...point(focus));
  };
};

// Only the trusted presenter handles clipboard writes. Copy the original
// Markdown, never an article's rendered tags, delivery metadata or controls.
window.gentCopyText = async (text) => {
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
};

window.gentMessageActions = (api, { scope, mark, removeMessages }) => {
  function deletion(copies) {
    const m = copies[0], multiple = copies.length > 1;
    const inbox = scope();
    const ids = copies.map(item => item.id);
    const title = multiple ? "Delete " + copies.length + " copies" : "Delete message";
    const name = m.user ? "To " + copies.map(a => a.chat_tag ? "#" + a.chat_tag : a.name).join(", ") : m.name;
    const preview = api.excerpt(m, 140);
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
        note: m.secret_entry && m.needs_input ? "This removes private entry from Inbox. The terminal request can still be used until it expires."
          : m.needs_input ? "This also clears the request for input without sending an answer."
          : m.user ? "Deleting from Inbox does not recall a sent message." : null,
        async remove() {
          if (scope() !== inbox) throw Error("Inbox changed. Review the message again.");
          await removeMessages(inbox, ids);
        },
      }),
    };
  }

  return function bind(node, copies, actions, trigger = node) {
    window.gentMenu.bind(node, () => {
      const m = copies[0];
      const items = actions();
      if (!m.user) items.push({
        title: m.reaction ? "Remove reaction " + m.reaction : "Acknowledge 👍",
        run: () => mark(m, m.reaction ? null : "👍", "reaction").catch(api.fail),
      }, {
        title: m.read ? "Mark as unread" : "Mark as read",
        run: () => mark(m).catch(api.fail),
      });
      items.push({ title: "Copy as Markdown", run: () => window.gentCopyText(m.text).catch(api.fail) });
      if (copies.length === 1)
        items.push({ title: "Copy message ID", run: () => window.gentCopyText(m.id).catch(api.fail) });
      items.push(deletion(copies));
      return items;
    }, trigger);
  };
};
