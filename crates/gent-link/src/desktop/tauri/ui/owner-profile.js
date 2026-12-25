// Presentation only. Profiles do not change login, chat routing or ownership.
window.gentOwner = (() => {
  const {el, byId, button} = window.gentUI;
  const card = byId("owner-profile");
  const form = el("form"), preview = el("span", null, "avatar own profile-preview");
  const username = el("input"), display = el("input"), file = el("input");
  const notice = el("span", null, "muted");
  const choose = button("Choose photo…", () => file.click());
  const remove = button("Remove photo", () => { draftImage = null; change(); });
  const cancel = button("Cancel", () => reset());
  const save = el("button", "Save profile", "primary");
  const fields = el("div", null, "profile-fields"), actions = el("div", null, "actions");
  let current, image, draftImage, editing, pending, scope, call, refreshing;
  let generation = 0;

  // Convert fixed-size pixel data once. Never assign a network or file URL.
  function photo(pixels) {
    if (!pixels) return null;
    const canvas = el("canvas");
    canvas.width = canvas.height = 128;
    const bytes = Uint8ClampedArray.from(atob(pixels), c => c.charCodeAt(0));
    canvas.getContext("2d").putImageData(new ImageData(bytes,128,128),0,0);
    return {pixels, src:canvas.toDataURL()};
  }
  async function crop(file) {
    if (!["image/jpeg","image/png","image/webp"].includes(file.type) || file.size > 16*1024*1024)
      throw Error("Choose a PNG, JPEG or WebP image up to 16 MiB.");
    const canvas = el("canvas");
    canvas.width = canvas.height = 128;
    const ctx = canvas.getContext("2d", {willReadFrequently:true});
    let bitmap;
    try {
      bitmap = await createImageBitmap(file);
      const side = Math.min(bitmap.width,bitmap.height);
      ctx.imageSmoothingQuality = "high";
      ctx.drawImage(bitmap,(bitmap.width-side)/2,(bitmap.height-side)/2,side,side,0,0,128,128);
    } catch {
      throw Error("Gent could not read this image. Try another photo.");
    } finally {
      bitmap?.close();
    }
    const bytes = ctx.getImageData(0,0,128,128).data;
    let binary = "";
    for (let i=0; i<bytes.length; i+=4096)
      binary += String.fromCharCode(...bytes.subarray(i,i+4096));
    return {pixels:btoa(binary), src:canvas.toDataURL()};
  }
  function paint(box, name, picture) {
    // The randomly assigned account ID gives every machine the same swatch.
    const seed = Array.from(scope || "").reduce((v,c) => (v*31 + c.charCodeAt(0)) >>> 0, 0);
    box.dataset.tone = seed % 5;
    if (picture) {
      const img = el("img");
      img.alt = "";
      img.src = picture.src;
      box.replaceChildren(img);
    } else box.textContent = name?.trim()[0]?.toUpperCase() || "Y";
  }
  function avatar(box) {
    paint(box, current?.profile.username, image);
  }
  function label(node = el("strong")) {
    node.className = "owner-name";
    node.textContent = current?.version ? current.profile.display_name || current.profile.username : "You";
    node.title = current ? "You · @" + current.profile.username : "You";
    return node;
  }
  function paintMessages() {
    document.querySelectorAll(".avatar.own:not(.profile-preview)").forEach(avatar);
    document.querySelectorAll(".owner-name").forEach(label);
  }
  function controls() {
    for (const node of [choose,remove,username,display,cancel,save]) node.disabled = !!pending;
    save.hidden = cancel.hidden = !editing;
    remove.hidden = !draftImage;
    choose.textContent = draftImage ? "Change photo…" : "Choose photo…";
    paint(preview, username.value, draftImage);
  }
  function reset() {
    editing = null;
    draftImage = image;
    username.value = current?.profile.username || "";
    display.value = current?.profile.display_name || "";
    file.value = notice.textContent = "";
    controls();
  }
  function change() {
    editing ??= current;
    notice.textContent = "";
    controls();
  }
  function accept(value) {
    current = value;
    image = photo(value.profile.avatar);
    paintMessages();
    card.hidden = false;
    if (!editing) reset();
    else notice.textContent = "Profile changed elsewhere. Cancel to load the latest version.";
  }
  function clear() {
    generation++;
    current = scope = image = editing = pending = refreshing = null;
    card.hidden = true;
    reset();
    paintMessages();
  }
  async function refresh(info, request) {
    if (typeof info.owner_version !== "string" || !info.inbox) return;
    if (scope !== info.inbox) clear();
    scope = info.inbox;
    call = request;
    if (pending || refreshing || current?.version === info.owner_version) return;
    const ticket = ++generation;
    refreshing = true;
    try {
      const value = await request("profile");
      if (generation === ticket && value.inbox === scope) accept(value);
    } catch { /* Background polling retries without interrupting the feed. */ }
    finally { if (generation === ticket) refreshing = false; }
  }
  async function run(task) {
    if (pending || !current) return;
    const ticket = ++generation;
    refreshing = false;
    pending = true;
    controls();
    try { await task(() => generation === ticket); }
    catch (error) { if (generation === ticket) notice.textContent = error.message; }
    finally { if (generation === ticket) { pending = false; controls(); } }
  }
  file.type = "file";
  file.accept = "image/png,image/jpeg,image/webp";
  file.hidden = true;
  file.onchange = () => {
    const picked = file.files[0];
    file.value = "";
    if (picked) run(async valid => {
      const next = await crop(picked);
      if (valid()) { draftImage = next; change(); }
    });
  };
  form.onsubmit = event => {
    event.preventDefault();
    if (!editing) return;
    run(async valid => {
      const profile = {username:username.value.trim(), display_name:display.value.trim() || null,
        avatar:draftImage?.pixels || null};
      const result = await call("set_profile",{inbox:editing.inbox, expected:editing.version, profile});
      if (!valid() || result.inbox !== scope) return;
      editing = null;
      accept(result);
      notice.textContent = "Profile saved";
    });
  };
  username.required = true;
  username.maxLength = 40;
  display.maxLength = 128;
  display.placeholder = "Same as username";
  for (const [name, input] of [["Username", username],["Display name", display]]) {
    const field = el("label", name, "field");
    input.autocomplete = "off";
    input.spellcheck = false;
    input.oninput = change;
    field.append(input);
    fields.append(field);
  }
  notice.setAttribute("role","status");
  actions.append(choose, remove, file, cancel, save, notice);
  preview.setAttribute("aria-hidden","true");
  form.append(preview, fields, actions);
  card.append(el("h2","Your profile"),el("p","Shown on your messages across your Gent devices.","muted"),form);
  return {avatar,label,refresh,clear};
})();
