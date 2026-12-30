// Desktop only. Use the Markdown token stream and highlighter syntax tree.
// Message text never becomes HTML, script, an image source or an IPC action.
window.gentMessageFormat = (api, byTag) => {
  const {el} = window.gentUI;
  const parser = new gentFormatting.MarkdownIt({html:false, linkify:true, maxNesting:24});
  parser.linkify.set({fuzzyLink:true, fuzzyEmail:false});
  parser.linkify.tlds(["app", "dev", "io", "ai", "link"], true);
  const normalize = parser.linkify.normalize.bind(parser.linkify);
  parser.linkify.normalize = match => {
    if (match.schema) normalize(match);
    else match.url = "https://" + match.url;
  };
  // The stock text rule consumes pipes before other rules can see them.
  // Stop at Markdown punctuation and pipes, leaving escaped/code text alone.
  const plain = /[^\n!#$%&*+\-:<=>@\[\\\]^_\x60{|}~]+/y;
  parser.inline.ruler.at("text", (state, silent) => {
    plain.lastIndex = state.pos;
    if (!plain.test(state.src)) return false;
    const end = Math.min(plain.lastIndex, state.posMax);
    if (!silent) state.pending += state.src.slice(state.pos, end);
    state.pos = end;
    return true;
  });
  parser.inline.ruler.before("emphasis", "spoiler", (state, silent) => {
    if (!state.src.startsWith("||", state.pos)) return false;
    const end = state.src.indexOf("||", state.pos + 2);
    if (end <= state.pos + 2 || end + 2 > state.posMax) return false;
    if (!silent) state.push("spoiler", "", 0).content = state.src.slice(state.pos + 2, end);
    state.pos = end + 2;
    return true;
  });
  const tags = new Set(["p","strong","em","s","blockquote","ul","ol","li",
    "h1","h2","h3","h4","h5","h6","table","thead","tbody","tr","td","th"]);
  const open = async url => {
    try { await window.gent.openMessageLink(url.href); }
    catch { api.fail(Error("Could not open the link in your browser.")); }
  };
  function review(url) {
    const dialog = el("dialog", null, "message-link-dialog");
    dialog.setAttribute("aria-label", "Open external link");
    const address = el("p", url.href);
    address.dir = "ltr";
    const cancel = api.button("Cancel", () => dialog.close());
    cancel.autofocus = true;
    const actions = el("div", null, "card-line");
    actions.append(cancel, api.button("Open in browser", () => {
      dialog.close();
      return open(url);
    }, "primary"));
    dialog.append(el("h2", "Open " + url.host + "?"), address, actions);
    dialog.onclose = () => dialog.remove();
    document.body.append(dialog);
    dialog.showModal();
    cancel.focus();
  }
  function link(raw, automatic) {
    const node = el("span");
    if (!raw || !/^https?:\/\/[^/\\]/i.test(raw) || raw.length > 8192) return node;
    let url;
    try { url = new URL(raw); } catch { return node; }
    if (url.username || url.password || url.href.length > 8192) return node;
    const masked = !automatic || url.hostname.includes("xn--");
    const follow = () => masked ? review(url) : open(url);
    node.title = url.href;
    node.className = "md-link" + (masked ? " md-masked" : "");
    node.tabIndex = 0;
    node.setAttribute("role", "link");
    node.onclick = e => {
      e.stopPropagation();
      if (e.isTrusted && getSelection()?.isCollapsed) follow();
    };
    node.onkeydown = e => {
      if (e.isTrusted && e.key === "Enter" && !e.repeat) {
        e.preventDefault();
        follow();
      }
    };
    window.gentMenu.bind(node, () => [
      {title:"Open in browser" + (masked ? "…" : ""), run:follow},
      {title:"Copy link", run:() => window.gentCopyText(url.href).catch(api.fail)},
    ]);
    return node;
  }

  function colorize(parent, nodes) {
    for (const token of nodes) {
      if (token.type === "text") parent.append(token.value);
      else if (token.tagName === "span") {
        const child = el("span");
        for (const name of token.properties.className || []) {
          if (/^hljs-[a-z_-]+$/.test(name)) child.classList.add(name);
        }
        colorize(child, token.children);
        parent.append(child);
      }
    }
  }
  function codeBlock(token) {
    const name = token.info.trim().split(/\s+/)[0].toLowerCase();
    const lang = /^[a-z0-9_+.#-]{1,32}$/.test(name) ? name : "";
    const block = el("div", null, "md-block");
    const pre = el("pre"), code = el("code");
    const text = token.content;
    const header = el("div", null, "md-bar");
    const copy = api.button("Copy", async () => {
      await window.gentCopyText(text);
      copy.textContent = "Copied";
      setTimeout(() => { copy.textContent = "Copy"; }, 1600);
    });
    copy.setAttribute("aria-label", "Copy code");
    header.append(el("span", lang || "Code"), copy);
    pre.tabIndex = 0;
    pre.setAttribute("aria-label", (lang ? lang + " " : "") + "code block");
    // Avoid language guessing and unbounded work on long pasted logs.
    if (lang && text.length <= 16384) {
      try {
        const tree = gentFormatting.colors(lang, text);
        if (tree) colorize(code, tree);
      } catch { /* Unknown syntax stays selectable as plain text. */ }
    }
    if (code.textContent !== text) code.textContent = text;
    pre.append(code);
    block.append(header, pre);
    return block;
  }

  function spoiler(value, context) {
    const box = el("span", null, "md-spoiler");
    const secret = el("span");
    render(secret, parser.parseInline(value, {})[0].children, context);
    function toggle(hidden) {
      secret.inert = hidden;
      box.dataset.hidden = String(hidden);
      box.title = hidden ? "Reveal spoiler" : "Hide spoiler";
      if (hidden) {
        box.setAttribute("role", "button");
        box.setAttribute("aria-label", box.title);
      } else {
        box.removeAttribute("role");
        box.removeAttribute("aria-label");
      }
    }
    box.tabIndex = 0;
    box.onclick = e => {
      e.stopPropagation();
      if (!e.target.closest('[role=link]') && getSelection()?.isCollapsed) toggle(!secret.inert);
    };
    box.onkeydown = e => {
      if (e.target === box && ["Enter", " "].includes(e.key)) {
        e.preventDefault();
        if (!e.repeat) toggle(!secret.inert);
      }
    };
    box.append(secret);
    toggle(true);
    return box;
  }

  function render(root, tokens, context) {
    const stack = [root];
    let inLink = false;
    for (const t of tokens) {
      if (--context.remaining < 0) throw Error("Large message");
      const parent = stack.at(-1);
      if (t.type === "inline") {
        render(parent, t.children, context);
      } else if (t.type === "text") {
        parent.append(inLink ? t.content : api.tags.text(t.content, byTag));
      } else if (t.type === "code_inline") {
        parent.append(el("code", t.content));
      } else if (t.type === "fence" || t.type === "code_block") {
        parent.append(codeBlock(t));
      } else if (t.type === "softbreak" || t.type === "hardbreak") {
        parent.append("\n");
      } else if (t.type === "hr") {
        parent.append(el("hr"));
      } else if (t.type === "spoiler") {
        parent.append(inLink ? t.content : spoiler(t.content, context));
      } else if (t.type === "image") {
        // Do not contact an image host just because a message was viewed.
        const image = inLink ? el("span") : link(t.attrGet("src"), false);
        image.append(t.content || "Image");
        parent.append(image);
      } else if (t.type === "link_open") {
        const node = link(t.attrGet("href"), t.info === "auto");
        parent.append(node);
        stack.push(node);
        inLink = true;
      } else if (t.type === "link_close") {
        inLink = false;
        stack.pop();
      } else if (t.nesting === -1) {
        stack.pop();
      } else if (t.nesting === 1 && tags.has(t.tag)) {
        const node = el(t.tag === "strong" && t.markup === "__" ? "u" : t.tag);
        if (t.tag === "ol" && t.attrGet("start")) node.start = Number(t.attrGet("start"));
        if (t.tag === "table") {
          const wrap = el("div", null, "md-table");
          wrap.append(node);
          parent.append(wrap);
        } else parent.append(node);
        stack.push(node);
      }
    }
  }
  function format(m) {
    const result = document.createDocumentFragment();
    // Keep the signed purpose and fixed private-entry receipt literal.
    if (m.secret_entry) {
      const card = m.secret_entry;
      const title = "Gent Secrets · " + card.purpose;
      // Local acceptance of the sealed response is not a destination receipt.
      if (card.state === "pending") result.append(title);
      else if (card.route) result.append(m.text);
      else if (card.state === "installed")
        result.append(title + "\n•••••••• · Received by " + card.recipient.node_name);
      else if (card.state === "sent") {
        // The daemon supplies a masked, verified status for all Inbox clients.
        // A legacy daemon only knows about submission.
        result.append(card.receipt ? m.text :
          title + "\n•••••••• · " + card.recipient.node_name + " · Receipt status unavailable");
      }
      else if (card.state === "expired") result.append(title + "\nExpired · No receipt confirmed");
      else result.append(m.text);
    } else {
      try {
        render(result, parser.parse(m.text, {}), {remaining: 4096});
      } catch {
        result.replaceChildren(document.createTextNode(m.text));
      }
    }
    return result;
  }
  // Use only text tokens for compact previews. In particular, never
  // expand a link destination or reveal the body of a spoiler.
  function plainText(text) {
    const parts = [];
    let automatic = false;
    for (const block of parser.parse(text, {})) {
      if (block.type === "fence" || block.type === "code_block") parts.push("Code block ");
      if (block.type !== "inline") continue;
      for (const token of block.children) {
        if (token.type === "link_close") automatic = false;
        else if (token.type === "link_open") {
          automatic = token.info === "auto" || token.info === "linkify";
          if (automatic) parts.push("Link");
        } else if (!automatic) {
          if (token.type === "text" || token.type === "code_inline") parts.push(token.content);
          else if (token.type === "image") parts.push("Image");
          else if (token.type === "spoiler") parts.push("[spoiler]");
          else if (token.type.endsWith("break")) parts.push(" ");
        }
      }
      parts.push(" ");
    }
    return parts.join("").trim();
  }
  return { format, link, plainText };
};
