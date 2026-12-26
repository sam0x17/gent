// In-memory view history only. Restore identifiers and filters against the
// current account. Going back must never resubmit an edit or an answer.
window.gentHistory = (() => {
  const { byId } = window.gentUI;
  const { tool } = window.gentIcons;
  const back = [],
    forward = [];
  let restoring = false,
    recorded = false;
  function capture() {
    const page = document.body.dataset.page;
    const chat = window.gentCenter.chat();
    const inbox = page === "inbox" || chat ? window.gentInbox.snapshot() : undefined;
    const grid = page === "dashboard" ? window.gentViews.snapshot() : undefined;
    return { page, chat: chat?.id, inbox, grid, scroll: byId(page)?.scrollTop };
  }
  function paint() {
    prev.disabled = !back.length || restoring;
    next.disabled = !forward.length || restoring;
  }
  function record() {
    if (restoring || recorded || !document.body.dataset.page) return;
    // A click can open the Inbox and then apply a tag in the same turn.
    recorded = true;
    queueMicrotask(() => {
      recorded = false;
    });
    back.push(capture());
    if (back.length > 80) back.shift();
    forward.length = 0;
    paint();
  }
  function move(from, to) {
    if (
      restoring ||
      !from.length ||
      document.querySelector("dialog[open]") ||
      document.body.classList.contains("dashboard-fullscreen")
    )
      return;
    const dest = from.pop();
    to.push(capture());
    restoring = true;
    paint();
    try {
      const center = window.gentCenter;
      center.restore(dest.page, dest.chat);
      if (dest.inbox && (dest.page === "inbox" || center.chat())) window.gentInbox.restore(dest.inbox);
      if (dest.grid) window.gentViews.restore(dest.grid);
      byId(dest.page).scrollTop = dest.scroll;
    } finally {
      restoring = false;
      paint();
    }
  }
  const prev = tool("chevron-right", "Back", () => move(back, forward));
  const next = tool("chevron-right", "Forward", () => move(forward, back));
  prev.id = "go-back";
  next.id = "go-forward";
  byId("breadcrumb").before(prev, next);
  paint();
  window.addEventListener("keydown", (e) => {
    if (
      e.defaultPrevented ||
      e.shiftKey ||
      document.querySelector("dialog[open]") ||
      e.target.closest("input,textarea,select,[contenteditable=true]")
    )
      return;
    const key =
      e.metaKey || e.ctrlKey
        ? e.key
        : e.altKey
          ? e.key.replace("ArrowLeft", "[").replace("ArrowRight", "]")
          : "";
    if (key !== "[" && key !== "]") return;
    e.preventDefault();
    (key === "[" ? prev : next).click();
  });
  return {
    record,
    back() {
      if (prev.disabled) return false;
      prev.click();
      return true;
    },
    forgetTag(name, chat) {
      for (const { inbox, chat: opened } of [...back, ...forward]) {
        if (!inbox) continue;
        if (chat && inbox.selectedChat === chat) inbox.selectedChat = null;
        if (!chat && inbox.selectedTag === name) inbox.selectedTag = null;
        const query = inbox.activity.query;
        if (chat && !opened && query.chat === chat) delete query.chat;
        if (!chat && query.tag === name) delete query.tag;
      }
    },
    clear() {
      back.length = forward.length = 0;
      paint();
    },
  };
})();
