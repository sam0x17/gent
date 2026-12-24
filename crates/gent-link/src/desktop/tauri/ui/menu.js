// Gent menus live only in the trusted Desktop shells. The paired Inbox keeps
// the browser's own menus. Never derive actions from the text under the pointer.
window.gentMenu = (() => {
  const { el, button } = window.gentUI;
  const bindings = new WeakMap();
  const identities = new WeakMap();
  let menu, opener, point;

  function close(restore = false) {
    if (!menu) return;
    watch.disconnect();
    menu.remove();
    if (opener.matches('[aria-haspopup="menu"]')) {
      opener.setAttribute("aria-expanded", "false");
      opener.removeAttribute("aria-controls");
    }
    if (restore && opener.isConnected) opener.focus({ preventScroll: true });
    menu = opener = point = null;
  }

  // Background reads can replace a tag, row or dashboard while the menu is up.
  const watch = new MutationObserver(() => {
    if (menu && (!opener.isConnected || !opener.getClientRects().length)) close();
  });

  function position() {
    if (!menu) return;
    const anchor = point?.cell || opener;
    const rect = anchor.getBoundingClientRect();
    let left = Math.max(rect.left, 0),
      right = Math.min(rect.right, innerWidth);
    let top = Math.max(rect.top, 0),
      bottom = Math.min(rect.bottom, innerHeight);
    for (let frame = anchor.parentElement; frame; frame = frame.parentElement) {
      const style = getComputedStyle(frame);
      if (style.overflow === "visible" || !frame.getClientRects().length) continue;
      const bounds = frame.getBoundingClientRect();
      if (style.overflowX !== "visible") {
        left = Math.max(left, bounds.left + frame.clientLeft);
        right = Math.min(right, bounds.left + frame.clientLeft + frame.clientWidth);
      }
      if (style.overflowY !== "visible") {
        top = Math.max(top, bounds.top + frame.clientTop);
        bottom = Math.min(bottom, bounds.top + frame.clientTop + frame.clientHeight);
      }
    }
    if (right <= left || bottom <= top) return close(!point);
    const x = point ? Math.max(left, Math.min(rect.left + point.x, right)) : left;
    const y = point ? Math.max(top, Math.min(rect.top + point.y, bottom)) : bottom + 2;
    const above = (point ? y : top - 2) - menu.offsetHeight;
    menu.style.left = Math.max(4, Math.min(x, innerWidth - menu.offsetWidth - 4)) + "px";
    menu.style.top = Math.max(4, y + menu.offsetHeight + 4 <= innerHeight ? y : above) + "px";
  }

  function show(trigger, items, event, last = false) {
    const toggle = trigger === opener && !event;
    close(toggle);
    if (toggle || trigger.disabled || !items.length || !trigger.isConnected) return;
    opener = trigger;
    if (event?.clientX || event?.clientY) {
      const cell = event.target.closest("td, .board-heading") || trigger;
      const rect = cell.getBoundingClientRect();
      point = { cell, x: event.clientX - rect.left, y: event.clientY - rect.top };
    }
    menu = el("div", null, "directory-menu");
    menu.id = "directory-menu";
    menu.setAttribute("role", "menu");
    const label = trigger.matches(".post-text")
      ? "Message actions"
      : trigger.getAttribute("aria-label") || trigger.title || trigger.textContent;
    menu.setAttribute("aria-label", label);
    for (const { title, run, destructive } of items) {
      const item = button(title, () => {
        const valid = trigger.isConnected && trigger.getClientRects().length && !trigger.disabled;
        close(true);
        if (valid) run();
      });
      item.setAttribute("role", "menuitem");
      if (destructive) item.classList.add("destructive");
      item.tabIndex = -1;
      menu.append(item);
    }
    if (trigger.matches('[aria-haspopup="menu"]')) {
      trigger.setAttribute("aria-expanded", "true");
      trigger.setAttribute("aria-controls", menu.id);
    }
    document.body.append(menu);
    if (!event) trigger.scrollIntoView({ block: "nearest", inline: "nearest" });
    position();
    if (!menu) return;
    watch.observe(document.body, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["hidden"],
    });
    (last ? menu.lastElementChild : menu.firstElementChild).focus({ preventScroll: true });
    menu.onkeydown = (e) => {
      const buttons = [...menu.children],
        i = buttons.indexOf(document.activeElement);
      const positions = {
        ArrowDown: (i + 1) % buttons.length,
        ArrowUp: (i + buttons.length - 1) % buttons.length,
        Home: 0,
        End: buttons.length - 1,
      };
      if (Object.hasOwn(positions, e.key)) {
        e.preventDefault();
        buttons[positions[e.key]].focus();
      } else if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        close(true);
      } else if (e.key === "Tab") close(true);
    };
  }

  function outside(event) {
    if (!menu || menu.contains(event.target)) return;
    if (opener.contains(event.target) && opener.matches('[aria-haspopup="menu"]')) return;
    close();
  }
  document.addEventListener("pointerdown", outside);
  document.addEventListener("focusin", outside);
  document.addEventListener("scroll", position, true);
  window.addEventListener("resize", position);
  window.addEventListener("blur", () => close());
  window.addEventListener("gent-message", ({ detail }) => {
    if (detail?.visible === false) close();
  });

  function bound(event) {
    for (const node of event.composedPath()) {
      const binding = bindings.get(node);
      if (binding) {
        const button = event.target.closest("button");
        // A row's separate remove button has no secondary action.
        if (button && button !== binding.trigger && node !== button) return;
        return binding;
      }
    }
  }
  document.addEventListener("keydown", (event) => {
    if (event.defaultPrevented || !(event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)))
      return;
    const binding = bound(event);
    if (!binding) return;
    event.preventDefault();
    if (!event.repeat) show(binding.trigger, binding.items(), event);
  });
  document.addEventListener("contextmenu", (event) => {
    if (event.defaultPrevented) return;
    const target = event.target;
    const field = target.closest("input,textarea");
    const selection = getSelection();
    const range = selection?.rangeCount && !selection.isCollapsed && selection.getRangeAt(0);
    const selected =
      range &&
      range.intersectsNode(target) &&
      ((!event.clientX && !event.clientY) ||
        [...range.getClientRects()].some(
          (r) =>
            event.clientX >= r.left &&
            event.clientX <= r.right &&
            event.clientY >= r.top &&
            event.clientY <= r.bottom,
        ));
    const text =
      field && !field.disabled && (field.selectionStart != null || ["email", "number"].includes(field.type));
    const binding = bound(event);
    if (binding && !text && (!selected || target.closest("button:not(.post-text)"))) {
      event.preventDefault();
      show(binding.trigger, binding.items(), event);
      return;
    }
    close();
    if (text || selected) {
      // GTK filters its stock actions natively. On macOS, ask AppKit to
      // present only editing commands. No text or clipboard data crosses IPC.
      if (!window.gent?.editMenu) return;
      event.preventDefault();
      if (!event.isTrusted) return;
      if (text && document.activeElement !== field) field.focus({ preventScroll: true });
      const mode = !text
        ? "selection"
        : field.readOnly
          ? "readonly"
          : field.type === "password"
            ? "password"
            : "edit";
      window.gent.editMenu(mode).catch(() => {});
      return;
    }
    event.preventDefault();
  });

  return {
    // Keep the open menu attached across a synchronous redraw of the same
    // control. If the target changed or vanished, the observer closes it.
    trigger(identity, create) {
      if (opener && identities.get(opener) === identity) {
        opener.replaceChildren();
        return opener;
      }
      const node = create();
      identities.set(node, identity);
      return node;
    },
    bind(node, items, trigger = node) {
      bindings.set(node, { trigger, items });
    },
    show,
    close,
    opener: () => opener,
  };
})();
