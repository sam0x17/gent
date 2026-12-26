(() => {
  const {byId,el,notice,readNotice,request,send,button,setActions,completed,operationProgress,external,directory,closeDialog} = window.gentUI;
  const settings = window.gentSettings, dashboards = window.gentDashboards;
  const center=window.gentCenter;
  const pages = [
    ["inbox","Inbox"], ["dashboard","Dashboard"], ["chats","Chats"], ["triggers","Triggers"], ["status","Nodes"],
    ["stats","Stats"], ["settings","Settings"], ["permissions","Permissions"], ["about","About"]
  ];
  const tabs = new Map(), reads = new Set(), reread = new Set();
  let current = "dashboard", visible = false, lastStatus, enrolled, statusOp = null, queuedAction = null;
  let lastStatusRead = null, statusQueued = false, statsOp = null, liveQueued = false;
  const nodes = directory("nodes", [["name","Node"],["state","Status"],["messaging","Signed messaging"],["role","Role"],["directory","Directory"],["route","Last transport"],["host","Hosted by"],["id","Node ID"]]);
  const chats = directory("chats", [["name","Chat"],["node","Node"],["provider","Provider"],["state","Registration"],["id","Chat ID"]]);
  let blockedNode, inventory;
  function showNodes(reply) {
    inventory=reply;
    const blocked=blockedNode && reply.rows?.some(row => row.state==="local" && row.id===blockedNode);
    if (blocked && byId("dialog").dataset.page==="nodes") closeDialog();
    nodes(blocked ? {...reply,actions:[]} : reply);
  }

  for (const [i,[id,title]] of pages.entries()) {
    const tab=button(title,() => center.navigate(id));
    center.decorate(id,tab,title);
    tab.id = "tab-"+id; tab.setAttribute("role","tab"); tab.setAttribute("aria-controls",id);
    const page=byId(id); page.setAttribute("role","tabpanel"); page.setAttribute("aria-labelledby",tab.id);
    page.tabIndex=0;
    tab.addEventListener("keydown",event => {
      if (event.altKey || event.ctrlKey || event.metaKey) return;
      const targets={ArrowDown:(i+1)%pages.length,ArrowUp:(i+pages.length-1)%pages.length,ArrowRight:(i+1)%pages.length,ArrowLeft:(i+pages.length-1)%pages.length,Home:0,End:pages.length-1};
      if (!(event.key in targets)) return;
      event.preventDefault();
      const [next]=pages[targets[event.key]]; select(next); tabs.get(next).focus();
    });
    byId("tabs").append(tab); tabs.set(id,tab);
  }
  function displayTabs() {
    byId("dashboard-fullscreen").hidden = current !== "dashboard";
    for (const [id,tab] of tabs) {
      const selected=id===current;
      tab.setAttribute("aria-selected",String(selected)); tab.tabIndex=selected ? 0 : -1;
      byId(id).hidden=!selected;
    }
    center.display(current);
    tabs.get(current).scrollIntoView({block:"nearest",inline:"nearest"});
  }
  function read(page, afterOperation = false) {
    if (reads.has(page)) {
      if (afterOperation) reread.add(page);
      return;
    }
    reads.add(page);
    window.gentUI.checking(page,true);
    request(page).catch(() => {
      reads.delete(page);
      window.gentUI.checking(page,false);
      reread.delete(page);
      if (page==="permissions") permissions({error:"Could not load cluster permissions."});
      if (page==="node_suspension_status") notice("relay-messaging","Relay messaging unavailable.",true);
    });
  }
  function service(action="refresh") {
    if (statusOp) {
      if (action==="refresh") statusQueued=true;
      else if (statusOp==="refresh" && !queuedAction) { queuedAction=action; daemonButtons(); }
      return;
    }
    lastStatusRead = Date.now();
    window.gentUI.checking("status",true);
    statusOp=action; daemonButtons();
    send(action).catch(() => snapshot({error:"Could not read daemon status. Refresh to try again."}));
  }
  function daemonButtons() {
    const m=lastStatus || {};
    const stop=!!(m.running || m.can_stop);
    const busy=!!queuedAction || (statusOp !== null && statusOp !== "refresh");
    byId("daemon-toggle").textContent=stop ? "Stop daemon" : "Start daemon";
    byId("daemon-toggle").disabled=busy || !(stop ? m.can_stop : m.can_start);
    byId("daemon-restart").disabled=busy || !m.can_stop;
  }
  byId("daemon-toggle").onclick=() => service(lastStatus?.can_stop ? "stop" : "start");
  byId("daemon-restart").onclick=() => service("restart");
  function loadStats(live) {
    if (statsOp) { if (live && statsOp==="stats") liveQueued=true; return; }
    statsOp=live ? "refresh_stats" : "stats";
    window.gentUI.checking("stats",true);
    if (live) notice("stats-notice","Requesting current reports from cluster nodes…");
    request(statsOp).catch(() => { liveQueued=false; stats({error:"Could not load cluster stats."}); });
  }
  function load(live=false) {
    if (!visible) return;
    switch (current) {
      case "dashboard": if (live) dashboards?.refresh?.(); break;
      case "inbox": window.gentInbox.load(); break;
      case "chats": read("chats"); if (center.chat()) window.gentInbox.load(); break;
      case "status": service(); read("cluster"); read("node_suspension_status"); break;
      case "triggers": window.gentTriggers.load(); break;
      case "permissions": read(current); window.gentTunnel.load(); break;
      case "settings": settings.load(); break;
      case "stats": loadStats(live); break;
      default: read(current);
    }
  }
  function machineReply(m) {
    if (m.error) { notice("bridge-error",m.error,true); return; }
    if (!m.ask) { service(); return; }
    if (!m.choice || !visible) return;
    const {name,prompt,mode}=m.choice;
    window.gentUI.present("Should this machine be the active network node for "+name+"?",
      [{key:"answer",title:"Type yes or no"}],"Confirm",
      ({answer}) => request("machine_answer",{prompt,answer}),[
        mode==="pending" ? "Another machine is active as "+name+"." : "Gent is passive on this machine.",
        "Type yes to move the network connection here. Type no to keep this machine passive."
      ]);
    const input=byId("dialog-body").querySelector("input");
    input.pattern="yes|no";
    input.title="Type yes or no in full";
  }
  function select(id, restoring = false) {
    if (id==="settings") request("machine_choice");
    if (!tabs.has(id) || current===id) return;
    window.gentHistory.record();
    current=id; displayTabs(); dashboards?.visible(visible);
    if (!restoring || id !== "inbox") load(id==="dashboard");
  }
  function present(message) {
    const wasVisible=visible, old=current;
    if (message.show) { visible=true; request("machine_choice"); }
    if (typeof message.visible==="boolean") visible=message.visible;
    window.gentInbox?.visibility(visible,()=>select("inbox"));
    if (message.show && tabs.has(message.tab)) current=message.tab;
    if (!visible && lastStatusRead === null) service();
    if (wasVisible===visible && old===current) return;
    if (!visible) closeDialog();
    displayTabs(); dashboards?.visible(visible); load();
    if (visible && current!=="status") service();
  }
  function snapshot(m) {
    window.gentUI.checking("status",false);
    statusOp=null;
    const action=queuedAction; queuedAction=null;
    notice("status-error",m.error,!!m.error);
    if ("state" in m || m.error) {
      lastStatus=m; center.status(m);
      if (typeof m.enrolled==="boolean" && enrolled!==m.enrolled) {
        enrolled=m.enrolled; if (enrolled) read("center"); settings.enrollment(enrolled); byId("account-card").open=!enrolled;
      }
      byId("health").hidden=!enrolled; byId("node-directory").hidden=!enrolled;
      byId("status-title").textContent=enrolled===false ? "Set up this node" : "Nodes";
      byId("local-node").textContent=m.node ? "Local node · "+m.node : "";
      byId("cluster-name").textContent=m.cluster || "Cluster";
      byId("daemon-state").textContent="Daemon "+String(m.state || "status unavailable").toLowerCase();
      byId("daemon-state").dataset.running=String(!!m.running);
      for (const [element,key] of [["sync","sync"],["queue","queue"],["chat-count","chats"]]) byId(element).textContent=m[key] ?? "—";
      byId("connection").textContent=[m.recovery,m.connection].filter(Boolean).join(" · ");
      byId("connection").hidden=!(m.recovery || m.connection);
      if (m.nodes || m.error) showNodes(m.nodes || {rows:[],actions:[]});
    }
    daemonButtons();
    if (action && visible && current==="status" && (action==="start" ? m.can_start : m.can_stop)) {
      statusQueued=false;
      service(action);
    } else if (statusQueued && visible) { statusQueued=false; service(); }
    else statusQueued=false;
  }
  function statsTable(id,caption,columns,rows,emptyText) {
    const outer=byId(id);
    if (!rows.length) { outer.replaceChildren(el("p",emptyText,"muted")); return; }
    const wrap=el("div",null,"table-wrap"), table=el("table");
    wrap.setAttribute("role","region"); wrap.setAttribute("aria-label",caption); wrap.tabIndex=0;
    table.setAttribute("aria-label",caption);
    const header=table.createTHead().insertRow();
    for (const [,label] of columns) { const th=el("th",label); th.scope="col"; header.append(th); }
    const body=table.createTBody();
    for (const data of rows) {
      const tr=body.insertRow();
      for (const [key] of columns) {
        const td=tr.insertCell(); td.textContent=data[key] ?? "—";
        if (key==="id" || key==="chat_id") td.className="identifier";
      }
    }
    wrap.append(table); outer.replaceChildren(wrap);
  }
  function permissions(m) {
    byId("permissions-title").textContent=m.title || "Cluster permissions";
    byId("permissions-detail").textContent=m.detail || "";
    setActions("permissions",m.error ? [] : m.actions);
    readNotice("permissions-notice", m.error);
  }

  function stats(m) {
    window.gentUI.checking("stats",false);
    statsOp=null;
    notice("stats-notice",m.error || m.notice,!!m.error); byId("stats-content").hidden=!!m.error;
    if (!m.error) {
      for (const key of ["coverage","outbound","babysitter"]) byId(key).textContent=m[key] || "";
      statsTable("senders","Top sending chats",[["name","Chat"],["messages","Messages"],["bytes","Payload size"],["chat_id","Chat ID"]],m.rows || [],"No sending chats in the reported activity.");
      statsTable("reports","Node reports",[["name","Node"],["status","Report"],["messages","Messages"],["bytes","Payload size"],["ordinary","Continuations"],["goals","Goal resumes"],["as_of","As of (UTC)"],["started","Tracking since (UTC)"],["backfill","Earlier activity"],["older_daemon","Older daemon activity"],["id","Node ID"]],m.nodes || [],"No node reports available.");
    }
    if (liveQueued) { liveQueued=false; loadStats(true); }
  }
  for (const radio of document.querySelectorAll("input[name=breakdown]")) radio.onchange=() => {
    byId("senders").hidden=radio.value!=="senders"; byId("reports").hidden=radio.value!=="reports";
  };

  const checkUpdate = byId("check-update"), installUpdate = byId("install-update");
  const updateProgress = byId("update-progress");
  let updateOffer, updating = false;
  function showUpdateProgress(label) {
    updateProgress.textContent = label || "";
    updateProgress.hidden = !label;
    if (label && updateOffer) {
      updateOffer = null;
      installUpdate.hidden = true;
      notice("about-notice", "");
    }
  }
  function updateResult(reply) {
    updating = false;
    checkUpdate.disabled = false;
    checkUpdate.textContent = "Check for updates";
    updateOffer = !reply.error && updateProgress.hidden ? reply.offer : null;
    installUpdate.hidden = !updateOffer;
    const message = reply.offer && !updateOffer ? "" : reply.notice;
    notice("about-notice", reply.error || message, !!reply.error);
  }
  function startUpdate(offer) {
    if (updating) return;
    updating = true;
    updateOffer = null;
    checkUpdate.disabled = true;
    installUpdate.hidden = true;
    checkUpdate.textContent = offer ? "Installing…" : "Checking…";
    notice("about-notice", offer ? "Keep Gent Desktop running until installation finishes." : "");
    request(offer ? "install_update" : "check_update", offer).catch(() =>
      updateResult({ error: "Could not start the request. Check for updates again." }));
  }
  checkUpdate.onclick = () => startUpdate();
  installUpdate.onclick = () => { if (updateOffer) startUpdate(updateOffer); };
  let aboutContent;
  function about(m) {
    readNotice("about-notice", m.error);
    const content=JSON.stringify([m.detail,m.version,m.revision,m.revision_url,m.latest_release,m.error]);
    if (content === aboutContent) return;
    aboutContent=content;
    const repo="https://github.com/sam0x17/gent", release=m.error ? {} : m.latest_release || {};
    const version=typeof release.version==="string" ? release.version.replace(/^v/,"") : "";
    const releaseUrl=/^[0-9][0-9A-Za-z.+-]{0,127}$/.test(version) && release.url===repo+"/releases/tag/v"+version ? release.url : null;
    const revision=m.revision || "", short=revision.slice(0,12);
    const commitUrl=/^[0-9a-f]{40}$/.test(revision) && (m.revision_url===releaseUrl || m.revision_url===repo+"/commit/"+revision) ? m.revision_url : null;
    const detail=byId("about-detail"), raw=m.detail || "";
    const prefix="Version "+m.version+" · ";
    detail.replaceChildren();
    if (m.version && raw.startsWith(prefix)) {
      detail.append("Version ", external(m.version,m.version===version ? releaseUrl : null)," · ");
      const rest=raw.slice(prefix.length);
      if (short && rest.startsWith(short)) detail.append(external(short,commitUrl),rest.slice(short.length));
      else detail.append(rest);
    } else detail.textContent=raw;
    const notes=typeof release.notes==="string" && release.notes.trim() ? release.notes : "";
    byId("release").hidden=!notes && !version;
    const heading=byId("release-heading"); heading.textContent=notes ? "Release notes" : "Latest release";
    if (version) heading.append(" ",external("v"+version,releaseUrl));
    byId("release-notes").textContent=notes;
  }
  byId("gent-site").replaceWith(external("gent.link","https://gent.link"));
  function receive(event) {
    const m=event.detail;
    if (!m || typeof m!=="object") return;
    if (Object.hasOwn(m,"update_progress")) { showUpdateProgress(m.update_progress); return; }
    if (m.page==="desktop_update") { updateResult(m); return; }
    if (m.page==="machine") { machineReply(m); return; }
    if (m.dashboard_visibility_changed) { dashboards.refresh(); return; }
    if (m.show || typeof m.visible==="boolean") { present(m); return; }
    if (!m.page) { if ("state" in m || m.error) snapshot(m); return; }
    if (!m.operation && Object.hasOwn(m,"progress")) { operationProgress(m); return; }
    if (m.operation) {
      completed(m, visible && current==="status" && !blockedNode);
      if (!m.error) {
        if (m.page==="nodes" || m.page==="cluster") service();
        if (m.page==="nodes" && visible && current==="status") read("node_suspension_status",true);
        if (m.page!=="nodes") read(m.page, true);
      }
      return;
    }
    if (reads.delete(m.page)) window.gentUI.checking(m.page,false);
    switch (m.page) {
      case "dashboard": dashboards?.receive(m); break;
      case "center": center.preferences(m); break;
      case "inbox": window.gentInbox.receive(m); break;
      case "cluster":
        byId("account-title").textContent=m.title==="Set up this node" ? "Account and setup" : m.title || "Account";
        byId("account-detail").textContent=m.detail || ""; setActions("cluster",m.actions);
        readNotice("cluster-notice", m.error);
        break;
      case "nodes": showNodes(m); break;
      case "node_suspension_status":
        notice("relay-messaging",m.detail ? "This node’s relay messaging · "+m.detail : "");
        if (typeof m.data_allowed==="boolean" && m.node_id) {
          blockedNode=m.data_allowed ? undefined : m.node_id;
          if (inventory) showNodes(inventory);
        }
        break;
      case "chats": if (m.rows) window.gentIcons.setProfiles(m.rows); chats(m); center.directory(m.rows || []); break;
      case "triggers": window.gentTriggers.receive(m); break;
      case "notification_access": window.gentMacNotifications.receive(m); break;
      case "settings": settings.receive(m); break;
      case "release_channel": settings.receiveChannel(m); break;
      case "stats": stats(m); break;
      case "permissions": permissions(m); break;
      case "tunnel_permissions": window.gentTunnel.receive(m); break;
      case "about": about(m); break;
    }
    if (reread.delete(m.page)) read(m.page);
  }
  window.gentUI.addRefreshIcon(byId("refresh"));
  byId("refresh").onclick=() => load(true);
  window.gentUI.setupDashboardFullscreen(() => select("dashboard"));
  center.setup(select);
  displayTabs();
  dashboards?.mount(byId("dashboard-content"));
  window.addEventListener("gent-message",receive);
  setInterval(() => {
    if (visible && current==="settings") settings.poll();
    if (!statusOp && (visible || (lastStatusRead !== null && Date.now() - lastStatusRead >= 60000))) service();
  },15000);
  setInterval(() => {
    if (lastStatus?.recovery && !statusOp) service();
  },3000);
  setInterval(() => {
    if (visible && current==="chats" && !byId("dialog").open && !byId("directory-menu")) read("chats");
  },60000);
  if (window.gent) window.gent.ready().catch(() => notice("bridge-error","Could not connect to Gent Desktop.",true));
  else notice("bridge-error","Open this window from Gent Desktop to connect to the supervisor.",true);
})();
