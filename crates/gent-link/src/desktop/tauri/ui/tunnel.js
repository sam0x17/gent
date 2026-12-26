// Only the trusted permissions page can submit decisions. The daemon binds
// each decision to the destination, requesting chat and outstanding request.
window.gentTunnel = (() => {
  const {byId, el, button, present, request} = window.gentUI;
  const card = byId("tunnel-card");
  const row = (...parts) => {
    const line = el("div", null, "card-line");
    line.append(...parts);
    return line;
  };
  const actions = (...buttons) => {
    const box = el("div",null,"actions");
    box.append(...buttons);
    return box;
  };
  const hint = text => el("p",text,"muted");
  const agentNotice = "When the source forwards its SSH agent, processes running as the destination user can use it for SSH logins until the tunnel closes.";
  const inspect = {op:"inspect"};
  let busy = false, selected = null, nodes = [], chats = [], rendered = "";
  function submit(action = inspect, notify) {
    if (busy) return;
    busy = true;
    card.setAttribute("aria-busy","true");
    if (action!==inspect || notify!==undefined) rendered = "";
    request("tunnel_permissions",{node:selected,action,notify}).catch(() =>
      receive({error:"Gent Desktop could not reach the daemon."}));
  }
  function load() { submit(); }
  const machine = id => nodes.find(n=>n.id===id)?.name || id;
  const chat = id => chats.find(c=>c.id===id)?.name || id;
  const short = id => String(id).slice(0,8);
  function who(name,id) {
    const label=el("div",null,"tunnel-person");
    label.append(el("strong",name),el("code",id));
    return label;
  }
  const titles = {human:"People",chat_node:"All chats from a node",chat:"Specific chats",reviewer:"Request reviewers"};
  const all = {human:"All enrolled nodes",chat_node:"All chats on all enrolled nodes"};
  function add(scope, view) {
    const target=machine(view.node);
    const eligible=nodes.filter(n=>!n.local && (scope!=="reviewer" || n.admin));
    const choices = [["","Select…"]];
    if (all[scope]) choices.push(["*",all[scope]]);
    if (scope==="chat") {
      for (const c of chats.filter(c=>eligible.some(n=>n.id===c.node))) {
        choices.push([c.id,c.name+" · "+machine(c.node)+" · "+short(c.id)]);
      }
    } else for (const n of eligible) choices.push([n.id,n.name+" · "+short(n.id)]);
    present("Allow access to "+target,[{key:"who",title:titles[scope],choices}],"Review",({who})=>{
      const label=choices.find(([id])=>id===who)[1];
      const explanation=scope==="reviewer"
        ? "This admin can approve exact chat requests, revoke chat grants and disconnect sessions."
        : "This gives full terminal access as the user running Gent on "+target+", including access to their files. The grant lasts until revoked.";
      const warning=who==="*" ? "This will replace individual grants for this group and include future members." : "";
      present("Allow "+label+"?",[],"Allow",()=>submit({op:"set",scope,subject:who,allow:true}),[explanation,scope==="reviewer"?"":agentNotice,warning],true);
    });
  }
  function section(text) {
    const group=el("section",null,"tunnel-section");
    group.append(el("h3",text));
    return group;
  }
  function receive(reply) {
    busy=false;
    card.removeAttribute("aria-busy");
    const key=JSON.stringify(reply);
    if (key===rendered) return;
    rendered=key;
    if (reply.nodes) nodes=reply.nodes;
    if (reply.chats) chats=reply.chats;
    const picker=el("select");
    picker.setAttribute("aria-label","Tunnel destination");
    const local=nodes.find(n=>n.local);
    picker.append(new Option((local?.name||"This machine")+" · local",""));
    for (const n of nodes.filter(n=>!n.local)) picker.append(new Option(n.name+" · "+short(n.id),n.id));
    picker.value=selected||"";
    picker.onchange=()=>{
      if (busy) { picker.value=selected||""; return; }
      selected=picker.value||null;
      rendered="";
      card.replaceChildren(hint("Checking tunnel permissions…"));
      load();
    };
    const head=row(el("h2","Gent Tunnel"),actions(picker,button("Refresh",load)));
    card.replaceChildren(head);
    const view=reply.view;
    if (selected && (reply.watching || view)) {
      const input=el("input");
      input.type="checkbox"; input.checked=!!reply.watching;
      input.onchange=()=>submit(inspect,input.checked);
      const follow=el("label",null,"tunnel-follow");
      follow.append(input,document.createTextNode("Notify here when a chat requests access to "+machine(selected)));
      card.append(follow);
    }
    if (reply.error) {
      card.append(el("p",reply.error,"tunnel-warning"));
      if (selected) card.append(hint("On the destination, add this computer under Request reviewers. Both nodes need direct transport."));
      if (!view) return;
    }
    if (!view) return;
    const {grants,requests,sessions}=view;
    const target=machine(view.node);
    const policy=grants.filter(g=>g.scope!=="reviewer");
    const note=policy.length ? "Access runs as the user who runs Gent on "+target+"." : "Incoming terminals are off. Approving a request grants that chat full shell access.";
    card.append(hint(note));
    if (requests.length) {
      const pending=section("Access requests");
      for (const r of requests) {
        const allow=()=>present("Allow "+r.name+" on "+target+"?",[],"Allow this chat",
          ()=>submit({op:"decide",request:r.id,approve:true}),[
            "This chat on "+machine(r.source)+" gets full access to the destination account and its files until revoked.",
            agentNotice,
            "Chat ID  "+r.chat, "Source node  "+r.source],true);
        pending.append(row(who(r.name+" · "+machine(r.source),r.chat),actions(
          button("Deny",()=>submit({op:"decide",request:r.id,approve:false})),button("Review request",allow,"primary"))));
      }
      card.append(pending);
    }
    if (sessions.length) {
      const open=section("Live terminals");
      for (const s of sessions) {
        open.append(row(who((s.chat?chat(s.chat):"Person")+" · "+machine(s.source),s.id),
          button("Disconnect",()=>submit({op:"disconnect",session:s.id}),"tunnel-warning")));
      }
      card.append(open);
    }
    for (const [title,scopes] of [["People",["human"]],["Chats",["chat_node","chat"]],["Request reviewers",["reviewer"]]]) {
      const list=grants.filter(g=>scopes.includes(g.scope));
      if (selected && !list.length) continue;
      const group=section(title);
      const label=group.firstChild;
      const tools=actions();
      if (!list.length) label.append(el("small",title==="Request reviewers"?"None":"Off","muted"));
      if (!selected && !list.some(g=>g.subject==="*")) {
        for (const scope of scopes) tools.append(button({human:"Allow node",chat_node:"Allow by node",chat:"Allow chat",reviewer:"Add reviewer"}[scope],()=>add(scope,view)));
      }
      group.append(row(label,tools));
      if (title==="Request reviewers") group.append(hint("Trusted admin machines can review and revoke chat access here. Select this destination in their Permissions page to enable notifications."));
      for (const grant of list) {
        const {subject,scope,source}=grant;
        const name=subject==="*" ? all[scope] : scope==="chat" ? chat(subject)+" · "+machine(source) :
          (scope==="chat_node"?"All chats on ":"")+machine(subject);
        const entry=row(subject==="*"?el("strong",name):who(name,subject));
        if (!selected || scope==="chat") entry.append(button("Revoke",()=>submit({op:"set",scope,subject,allow:false}),"tunnel-warning"));
        group.append(entry);
      }
      card.append(group);
    }
    if (!selected && (grants.length || sessions.length || requests.length)) {
      card.append(row(hint("Clear all grants, reviewers and requests on this machine."),
        button("Disable all and disconnect",()=>submit({op:"disable"}),"tunnel-warning")));
    }
  }
  setInterval(()=>{
    if (!document.hidden && !byId("permissions").hidden && !byId("dialog").open && !card.contains(document.activeElement)) load();
  },5000);
  return {load,receive};
})();
