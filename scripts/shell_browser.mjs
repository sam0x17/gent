// Run with playwright-core on NODE_PATH and CHROME pointing to Chromium.
// The stub accepts only permission requests. It cannot start a terminal.
import { createRequire } from "node:module";
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import path from "node:path";
const { chromium } = createRequire(import.meta.url)("playwright-core");
const browser = await chromium.launch({executablePath:process.env.CHROME});
try {
  const page=await browser.newPage({viewport:{width:1060,height:820}});
  const errors=[];
  page.setDefaultTimeout(4000);
  page.on("pageerror",error=>errors.push(error.message));
  await page.addInitScript(()=>{
    const id=n=>"12345678-1234-4123-8123-"+String(n).padStart(12,"0");
    const emit=detail=>window.dispatchEvent(new CustomEvent("gent-message",{detail}));
    const nodes=[{id:id(1),name:"Studio",local:true},{id:id(2),name:"Laptop",admin:true}];
    const chats=[{id:id(3),name:"Release monitor",node:id(2)}];
    const view={node:id(1),local:true,grants:[],sessions:[],requests:[
      {id:id(4),source:id(2),chat:id(3),name:"Release monitor"}
    ]};
    window.actions=[];
    window.gent={
      ready:async()=>emit({show:true,visible:true,tab:"permissions"}),
      send:async({op,action})=>{
        if(op==="permissions") return emit({page:op,title:"Cluster permissions",actions:[]});
        if(op!=="tunnel_permissions") return;
        window.actions.push(action);
        if(action.op==="decide") {
          view.requests=[];
          view.grants=[{scope:"chat",subject:id(3),source:id(2)}];
          view.sessions=[{id:id(5),source:id(2),chat:id(3)}];
        }
        if(action.op==="disconnect") view.sessions=[];
        if(action.op==="set") view.grants=action.allow?[{...action,source:id(2)}]:[];
        if(action.op==="disable") view.grants=[];
        emit({page:op,view,nodes,chats});
      }
    };
  });
  await page.goto(pathToFileURL(path.resolve("crates/gent-link/src/desktop/tauri/ui/index.html")).href);
  const click=name=>page.getByRole("button",{name,exact:true}).click();
  await page.getByRole("heading",{name:"Gent Shell",exact:true}).waitFor();
  await click("Review request");
  assert.match(await page.locator("#dialog").innerText(),/SSH agent/);
  await click("Cancel");
  assert.equal((await page.evaluate(()=>actions.filter(a=>a.op==="decide"))).length,0);
  await click("Review request");
  await click("Allow this chat");
  assert.deepEqual(await page.evaluate(()=>actions.at(-1)),{op:"decide",request:"12345678-1234-4123-8123-000000000004",approve:true});
  if(process.env.SHELL_PREVIEW) await page.screenshot({path:process.env.SHELL_PREVIEW});
  await click("Disconnect");
  await click("Revoke");
  assert.equal((await page.evaluate(()=>actions.at(-1))).allow,false);
  await click("Allow node");
  await page.locator("#dialog select").selectOption({index:2});
  await click("Review");
  assert.match(await page.locator("#dialog").innerText(),/SSH agent/);
  await click("Allow");
  await click("Disable all and disconnect");
  assert.equal((await page.evaluate(()=>actions.at(-1))).op,"disable");
  await page.setViewportSize({width:640,height:720});
  assert(await page.locator("#shell-card").evaluate(e=>e.scrollWidth<=e.clientWidth));
  assert.deepEqual(errors,[]);
  console.log("Gent Shell permissions, confirmation, disconnect, revoke, off and compact layout passed.");
} finally {
  await browser.close();
}
