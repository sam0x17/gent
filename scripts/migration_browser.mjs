// Run from the workspace root with playwright-core on NODE_PATH and CHROME set.
// The stub records the typed request and issues supervisor progress events.
import { createRequire } from "node:module";
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import path from "node:path";
const { chromium } = createRequire(import.meta.url)("playwright-core");
const browser = await chromium.launch({executablePath: process.env.CHROME});
try {
  const page = await browser.newPage({viewport:{width:960,height:700},colorScheme:"dark"});
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  page.setDefaultTimeout(5000);
  await page.addInitScript(() => {
    const chat = {
      id:"12345678-1234-4123-8123-000000000001", name:"Builder", node:"node-one",
      local:true, provider:"quip", generation:3, state:"Registered", actions:["migrate_chat"]
    };
    window.emit = detail => window.dispatchEvent(new CustomEvent("gent-message",{detail}));
    window.gent = {
      ready:async () => window.emit({show:true,visible:true,tab:"chats"}),
      send:async ({op,action}) => {
        if (op==="chats") window.emit({page:op,rows:[chat],actions:[{kind:"migrate_chat",row:true,title:"Move chat…"}]});
        if (op==="manage") window.sent = action;
      }
    };
  });
  await page.goto(pathToFileURL(path.resolve("crates/gent-link/src/desktop/tauri/ui/index.html")).href);
  const click = text => page.getByText(text, {exact:true}).click();
  const event = value => page.evaluate(data => window.emit({page:"chats", ...data}),value);
  async function start() {
    await page.getByTitle("More actions for Builder").click();
    await click("Move chat…");
    const form = page.locator("#dialog");
    const submit = form.locator("button[type=submit]");
    assert(await submit.isDisabled());
    await form.locator("input").nth(0).fill("studio");
    await form.locator("input").nth(1).fill("~/workspace/builder");
    await submit.click();
    assert.deepEqual(await page.evaluate(()=>window.sent), {
      kind:"migrate_chat", id:"12345678-1234-4123-8123-000000000001", expected_generation:3,
      ssh:"studio", destination:"~/workspace/builder"
    });
  }
  await start();
  await event({progress:"2 Copying project files · 43%"});
  assert.equal(await page.locator("#move-meter").evaluate(el=>el.value),43);
  if (process.env.MOVE_PREVIEW) await page.locator("#dialog").screenshot({path:process.env.MOVE_PREVIEW});
  await click("Hide");
  await event({progress:"3 Importing Quip conversation 1 of 2"});
  await page.locator("#chat-move button").click();
  assert.match(await page.locator("#move-status").innerText(),/1 of 2/);
  await event({operation:true,notice:"The source files were kept."});
  assert.equal(await page.locator("#dialog-title").textContent(),"Chat moved");
  assert.equal(await page.locator(".move-steps [data-state=done]").count(),4);
  await click("Done");
  await page.setViewportSize({width:640,height:650});
  await start();
  await event({operation:true,error:"Destination already exists."});
  assert.equal(await page.locator("#dialog-title").textContent(),"Move interrupted");
  assert.equal(await page.locator("#move-status").textContent(),"Destination already exists.");
  assert(await page.locator("#dialog").evaluate(el=>el.scrollWidth<=el.clientWidth));
  await click("Done");
  assert.deepEqual(errors,[]);
  console.log("Move form, progress, hide, reopen, completion and conflict passed.");
} finally {
  await browser.close();
}
