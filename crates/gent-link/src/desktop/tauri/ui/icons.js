// Lucide. The icon paths below are build-time constants. See licenses.txt.
window.gentIcons = (() => {
  const paths = {
    activity:
      '<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2" />',
    "app-window":
      '<rect x="2" y="4" width="20" height="16" rx="2" />  <path d="M14 4v4" />  <path d="M18 4v4" />  <path d="M2 8h20" />',
    "arrow-up": '<path d="m5 12 7-7 7 7" />  <path d="M12 19V5" />',
    "arrow-up-right": '<path d="M7 7h10v10" />  <path d="M7 17 17 7" />',
    bell: '<path d="M10.268 21a2 2 0 0 0 3.464 0" />  <path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" />',
    "chart-no-axes-combined":
      '<path d="M12 16v5" />  <path d="M16 14.639V21" />  <path d="M20 10.656V21" />  <path d="m22 3-8.646 8.646a.5.5 0 0 1-.708 0L9.354 8.354a.5.5 0 0 0-.707 0L2 15" />  <path d="M4 18.463V21" />  <path d="M8 14.656V21" />',
    check: '<path d="M20 6 9 17l-5-5" />',
    "check-check": '<path d="M18 6 7 17l-5-5" />  <path d="m22 10-7.5 7.5L13 16" />',
    "chevron-right": '<path d="m9 18 6-6-6-6" />',
    "circle-alert":
      '<circle cx="12" cy="12" r="10" />  <line x1="12" x2="12" y1="8" y2="12" />  <line x1="12" x2="12.01" y1="16" y2="16" />',
    "circle-help":
      '<circle cx="12" cy="12" r="10" />  <path d="M9 9.5a3 2.5 0 0 1 6 0c0 2-2 2-3 3.5" />  <path d="M12 17h.01" />',
    clock: '<circle cx="12" cy="12" r="10" />  <path d="M12 6v6l4 2" />',
    cloud: '<path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9" />',
    "corner-up-left": '<path d="M20 20v-7a4 4 0 0 0-4-4H4" />  <path d="M9 14 4 9l5-5" />',
    database:
      '<ellipse cx="12" cy="5" rx="9" ry="3" />  <path d="M3 5v14a9 3 0 0 0 18 0V5" />  <path d="M3 12a9 3 0 0 0 18 0" />',
    "flask-conical":
      '<path d="M14 2v6a2 2 0 0 0 .245.96l5.51 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.755-2.96l5.51-10.08A2 2 0 0 0 10 8V2" />  <path d="M6.453 15h11.094" />  <path d="M8.5 2h7" />',
    hash: '<line x1="4" x2="20" y1="9" y2="9" />  <line x1="4" x2="20" y1="15" y2="15" />  <line x1="10" x2="8" y1="3" y2="21" />  <line x1="16" x2="14" y1="3" y2="21" />',
    inbox:
      '<polyline points="22 12 16 12 14 15 10 15 8 12 2 12" />  <path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11" />',
    "layout-dashboard":
      '<rect width="7" height="9" x="3" y="3" rx="1" />  <rect width="7" height="5" x="14" y="3" rx="1" />  <rect width="7" height="9" x="14" y="12" rx="1" />  <rect width="7" height="5" x="3" y="16" rx="1" />',
    "layout-grid":
      '<rect width="7" height="7" x="3" y="3" rx="1" />  <rect width="7" height="7" x="14" y="3" rx="1" />  <rect width="7" height="7" x="14" y="14" rx="1" />  <rect width="7" height="7" x="3" y="14" rx="1" />',
    "message-square":
      '<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z" />',
    "messages-square":
      '<path d="M16 10a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 14.286V4a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z" />  <path d="M20 9a2 2 0 0 1 2 2v10.286a.71.71 0 0 1-1.212.502l-2.202-2.202A2 2 0 0 0 17.172 19H10a2 2 0 0 1-2-2v-1" />',
    monitor:
      '<rect width="20" height="14" x="2" y="3" rx="2" />  <line x1="8" x2="16" y1="21" y2="21" />  <line x1="12" x2="12" y1="17" y2="21" />',
    moon: '<path d="M20.985 12.486a9 9 0 1 1-9.473-9.472c.405-.022.617.46.402.803a6 6 0 0 0 8.268 8.268c.344-.215.825-.004.803.401" />',
    "package-check":
      '<path d="M12 22V12" />  <path d="m16 17 2 2 4-4" />  <path d="M21 11.127V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.729l7 4a2 2 0 0 0 2 .001l1.32-.753" />  <path d="M3.29 7 12 12l8.71-5" />  <path d="m7.5 4.27 8.997 5.148" />',
    "panel-left": '<rect width="18" height="18" x="3" y="3" rx="2" />  <path d="M9 3v18" />',
    "panel-right": '<rect width="18" height="18" x="3" y="3" rx="2" />  <path d="M15 3v18" />',
    paperclip:
      '<path d="m16 6-8.414 8.586a2 2 0 0 0 2.829 2.829l8.414-8.586a4 4 0 1 0-5.657-5.657l-8.379 8.551a6 6 0 1 0 8.485 8.485l8.379-8.551" />',
    pin: '<path d="M12 17v5" />  <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />',
    "pin-off":
      '<path d="M12 17v5" />  <path d="M15 9.34V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H7.89" />  <path d="m2 2 20 20" />  <path d="M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h11" />',
    plus: '<path d="M5 12h14" />  <path d="M12 5v14" />',
    "refresh-cw":
      '<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" />  <path d="M21 3v5h-5" />  <path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" />  <path d="M8 16H3v5" />',
    reply: '<path d="M20 18v-2a4 4 0 0 0-4-4H4" />  <path d="m9 17-5-5 5-5" />',
    rocket:
      '<path d="M12 15v5s3.03-.55 4-2c1.08-1.62 0-5 0-5" />  <path d="M4.5 16.5c-1.5 1.26-2 5-2 5s3.74-.5 5-2c.71-.84.7-2.13-.09-2.91a2.18 2.18 0 0 0-2.91-.09" />  <path d="M9 12a22 22 0 0 1 2-3.95A12.88 12.88 0 0 1 22 2c0 2.72-.78 7.5-6 11a22.4 22.4 0 0 1-4 2z" />  <path d="M9 12H4s.55-3.03 2-4c1.62-1.08 5 .05 5 .05" />',
    "rows-3":
      '<rect width="18" height="18" x="3" y="3" rx="2" />  <path d="M21 9H3" />  <path d="M21 15H3" />',
    search: '<path d="m21 21-4.34-4.34" />  <circle cx="11" cy="11" r="8" />',
    settings:
      '<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915" />  <circle cx="12" cy="12" r="3" />',
    "settings-2":
      '<path d="M14 17H5" />  <path d="M19 7h-9" />  <circle cx="17" cy="17" r="3" />  <circle cx="7" cy="7" r="3" />',
    "shield-check":
      '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" />  <path d="m9 12 2 2 4-4" />',
    smile:
      '<path d="M15 10V9" />  <path d="M16.472 15a6 6 0 0 1-8.943 0" />  <path d="M9 10V9" />  <circle cx="12" cy="12" r="10" />',
    sun: '<circle cx="12" cy="12" r="4" />  <path d="M12 2v2" />  <path d="M12 20v2" />  <path d="m4.93 4.93 1.41 1.41" />  <path d="m17.66 17.66 1.41 1.41" />  <path d="M2 12h2" />  <path d="M20 12h2" />  <path d="m6.34 17.66-1.41 1.41" />  <path d="m19.07 4.93-1.41 1.41" />',
    tag: '<path d="M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z" />  <circle cx="7.5" cy="7.5" r=".5" fill="currentColor" />',
    terminal: '<path d="M12 19h8" />  <path d="m4 17 6-6-6-6" />',
    users:
      '<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" />  <path d="M16 3.128a4 4 0 0 1 0 7.744" />  <path d="M22 21v-2a4 4 0 0 0-3-3.87" />  <circle cx="9" cy="7" r="4" />',
    x: '<path d="M18 6 6 18" />  <path d="m6 6 12 12" />',
  };
  const { el, button } = window.gentUI;
  function icon(key, size = 17) {
    const node = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    for (const [name, value] of Object.entries({
      "aria-hidden": true,
      width: size,
      height: size,
      viewBox: "0 0 24 24",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": 1.7,
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
    }))
      node.setAttribute(name, value);
    node.innerHTML = paths[key];
    return node;
  }
  function tool(key, title, run) {
    const b = button("", run, "tool");
    b.title = title;
    b.setAttribute("aria-label", title);
    b.append(icon(key));
    return b;
  }
  function avatar(id, own = false) {
    const box = el("span", own ? "You" : "", "avatar");
    box.setAttribute("aria-hidden", "true");
    if (own) box.classList.add("own");
    else {
      const hash = Array.from(id).reduce((v, c) => (v * 31 + c.charCodeAt(0)) >>> 0, 0);
      box.dataset.tone = hash % 5;
      box.append(
        icon(
          ["rocket", "terminal", "flask-conical", "database", "app-window", "package-check", "cloud"][
            hash % 7
          ],
          18,
        ),
      );
    }
    return box;
  }
  function badge(n) {
    const b = el("span", n > 99 ? "99+" : n, "badge");
    b.hidden = !n;
    return b;
  }
  return { icon, tool, avatar, badge };
})();
