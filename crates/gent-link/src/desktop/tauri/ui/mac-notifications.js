// The OS controls alert and badge visibility independently. These settings
// belong to this Mac, even when multiple devices share the same Inbox.
window.gentMacNotifications = (() => {
  const {el, byId, button} = window.gentUI;
  const card = el("section",null,"card");
  const details = el("p",null,"muted"), hint = el("p",null,"muted");
  const request = button("Request permission", () => run("request"),"primary");
  const open = button("Open Notification Settings…", () => run("open"));
  const check = button("Check again", () => run("check"));
  let timer;
  details.setAttribute("role","status");
  const controls = el("div",null,"actions");
  controls.append(request,open,check);
  card.append(el("h2","macOS notifications"),details,hint,controls);
  card.hidden = request.hidden = true;
  byId("preferences").before(card);

  function waiting(value) {
    for (const item of [request,open,check]) item.disabled = value;
    clearTimeout(timer);
  }
  function receive(info) {
    waiting(false);
    const state = info.authorization;
    request.hidden = state !== "not_determined";
    const allowed = state === "authorized" || state === "provisional";
    open.hidden = !request.hidden;
    if (state === "unavailable") {
      details.textContent = "Gent couldn't check notification permissions.";
      hint.textContent = "Open System Settings → Notifications → Gent to check this Mac.";
    } else if (!request.hidden) {
      details.textContent = "Permission hasn't been granted yet.";
      hint.textContent = "Allow Gent to show banners and the Inbox count on the Dock icon.";
    } else {
      details.textContent = "Notifications " + (allowed ? "allowed" : "off")
        + "  ·  Banners " + (allowed && info.alerts ? "on" : "off")
        + "  ·  Dock badge " + (allowed && info.badges ? "on" : "off");
      const count = info.inbox_count;
      if (allowed && info.badges && Number.isSafeInteger(count))
        details.textContent += "  ·  Inbox count " + count;
      hint.textContent = !allowed
        ? "In System Settings → Notifications → Gent, turn on Allow Notifications and Badge application icon."
        : !info.badges
        ? "In System Settings → Notifications → Gent, turn on Badge application icon."
        : !Number.isSafeInteger(count)
        ? "Waiting for the Inbox count. Choose Check again in a few seconds."
        : !info.tile_applied
        ? "macOS didn’t confirm the Dock label. Choose Check again to reapply it."
        : count === 0
        ? "No open questions or unread messages. The Dock badge is clear."
        : "Gent set the Dock label to " + (count > 99 ? "99+" : count)
          + ". If it’s hidden, check whether Focus is hiding notification badges.";
      if (allowed && info.badges && !info.alerts)
        hint.textContent += " Choose a banner style in System Settings → Notifications → Gent.";
    }
  }
  async function run(action) {
    if (!window.gent?.notificationAccess || byId("settings").hidden || check.disabled) return;
    card.hidden = false;
    if (action !== "open") {
      waiting(true);
      if (!details.textContent) details.textContent = "Checking this Mac…";
      timer = setTimeout(() => receive({authorization:"unavailable"}), action === "request" ? 60000 : 8000);
    }
    try { await window.gent.notificationAccess(action); }
    catch { receive({authorization:"unavailable"}); }
  }
  const load = () => run("check");
  window.addEventListener("focus",load);
  return {load,receive};
})();
