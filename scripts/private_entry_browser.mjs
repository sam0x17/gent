// Exercise the real Inbox renderer with a synthetic native bridge. The separate
// WebKit fixture covers the live native bridge, sealing and file delivery.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import path from "node:path";

export function privateFixture() {
  const collector = { chat_id:"builder", node_id:"node", generation:1, chat_name:"Release", node_name:"Studio" };
  const recipient = { ...collector, chat_id:"destination", chat_name:"Deploy", node_name:"Staging" };
  const prompt = { message:"Check the staging project. <b>Only continue if expected.</b>",
    url:"https://fixture.example/review?target=one%2Ftwo&mode=test" };
  let active, acknowledge, mismatch = false, connecting = false;
  const sent = [], reviews = [];
  const views = [];
  function handle(req) {
    if (req.secret_view) {
      assert.deepEqual(req.secret_view, {id:active.id, public_key:"fixture-key"});
      views.push(req.secret_view);
      return {armor:"encrypted-fixture"};
    }
    if (req.secret_review) {
      reviews.push(req.secret_review.id);
      assert.equal(req.secret_review.id, active.id);
      if (connecting) return {waiting_for:"connection"};
      const { expires_at, ...ready } = active.secret_entry;
      return { ready:{ ...ready, public_key:"fixture", recipient:mismatch ? collector : ready.recipient },
        binding:"fixture-binding", prompt, expires_at, route:active.secret_entry.route };
    }
    sent.push(req.secret_submit);
    return new Promise(resolve => { acknowledge = resolve; });
  }
  async function test(page, mobile, post, bump) {
    async function respond(result) {
      for (let i = 0; !acknowledge && i < 100; i++) await page.waitForTimeout(10);
      assert.ok(acknowledge, "expected a sealed submission");
      acknowledge(result);
      acknowledge = null;
    }
    const field = page.locator('.feed input[type=password]');
    const card = page.locator(".feed .private-entry");
    const add = (seconds = 120, destination = recipient) => {
      active = post("Gent Secrets · Staging project");
      Object.assign(active, { fields:[], secret_entry:{ state:"pending", purpose:"Staging project",
        request_id:randomUUID(), expires_at:Math.floor(Date.now()/1000)+seconds, collector, recipient:destination } });
    };
    if (!mobile) await page.evaluate(() => {
      window.gent.sealEntry = async (key, value) => {
        if (key !== "fixture" || value !== "synthetic-only") throw Error();
        return new Promise((resolve, reject) => {
          window.finishSeal = () => resolve("sealed-only");
          window.failSeal = () => reject(Error("synthetic-only"));
        });
      };
      window.gent.openMessageLink = async url => { window.openedFixture = url; };
    });
    add();
    await page.locator(".ib-alert").getByRole("button", {name:"Dismiss"}).click();
    if (mobile) {
      assert.equal(await page.locator("input[type=password]:visible").count(), 0);
      assert.deepEqual(reviews, []);
      return;
    }

    const submit = card.getByRole("button", {name:"Send secret",exact:true});
    await field.waitFor();
    assert.equal(await card.locator(".private-instructions").textContent(), prompt.message);
    assert.equal(await card.locator("b").count(), 0);
    assert.ok(await submit.isDisabled());
    await card.getByRole("link", {name:"fixture.example"}).click();
    const dialog = page.getByRole("dialog", {name:"Open external link"});
    assert.equal(await dialog.locator("p").textContent(), prompt.url);
    assert.equal(await page.evaluate(() => window.openedFixture), undefined);
    await dialog.getByText("Open in browser").click();
    assert.equal(await page.evaluate(() => window.openedFixture), prompt.url);
    if (process.env.INBOX_SCREENSHOTS) {
      for (const scheme of ["light", "dark"]) {
        await page.emulateMedia({colorScheme:scheme});
        await card.screenshot({ path:path.join(process.env.INBOX_SCREENSHOTS, "private-" + scheme + ".png") });
      }
    }
    await field.fill("discard");
    await page.locator(".toolbar").getByRole("button", {name:"Inbox settings", exact:true}).click();
    await page.waitForTimeout(600); // Allow detached control cleanup to run.
    await page.getByRole("button", {name:"Back to inbox"}).click();
    await field.waitFor();
    assert.equal(await field.inputValue(), "");
    await field.fill("discard");
    await field.press("Escape");
    assert.equal(await field.inputValue(), "");
    await field.fill("discard");
    await page.evaluate(() => dispatchEvent(new Event("blur")));
    assert.equal(await field.inputValue(), "");
    await field.fill("discard");
    await field.evaluate(input => {
      const clipboardData = new DataTransfer();
      clipboardData.setData("text/plain", "one\ntwo");
      input.dispatchEvent(new ClipboardEvent("paste", {clipboardData, cancelable:true}));
    });
    assert.equal(await field.inputValue(), "");
    assert.ok(await submit.isDisabled());
    // Respond to a private request from Needs input while an unrelated
    // draft is open. A refresh must not clear or replace this view.
    const other = post("Keep my other question open");
    other.notify = false;
    await page.evaluate(() => window.gentInbox.desktop.channel({pending:true}));
    const otherRow = page.locator('.feed article[data-id="' + other.id + '"]');
    await otherRow.getByRole("button",{name:"Reply",exact:true}).click();
    const draft = page.locator(".compose-bar textarea");
    await draft.fill("Keep this draft");
    await field.fill("synthetic-only");
    await field.press("Enter");
    assert.deepEqual(sent, []);
    // A primary press can give focus to the scrollable feed instead of
    // the button. Reproduce the focus change unless the press was handled.
    await submit.evaluate(button => button.addEventListener("mousedown", event => {
      if (!event.defaultPrevented) {
        const feed = button.closest(".feed");
        feed.tabIndex = -1;
        feed.focus();
      }
    }));
    const original = await field.elementHandle();
    await submit.hover();
    await page.mouse.down();
    await page.mouse.move(1, 1);
    await page.mouse.up();
    assert.equal(await field.inputValue(), "synthetic-only");
    assert.deepEqual(sent, []);
    await page.evaluate(() => {
      const feed = document.querySelector("#inbox .feed");
      window.hadEmptyFrame = false;
      window.feedMonitor = new MutationObserver(changes => {
        if (changes.some(change => [...change.addedNodes].some(node => node.matches?.(".feed-empty"))))
          window.hadEmptyFrame = true;
      });
      window.feedMonitor.observe(feed, {childList:true});
    });
    const before = await otherRow.elementHandle();
    const receiptRow = page.locator(".feed > .private-receipt:last-child");
    await submit.click();
    await receiptRow.getByText("Encrypting…").waitFor();
    assert.ok((await receiptRow.innerText()).includes("••••••••"));
    assert.ok((await receiptRow.innerText()).includes("to Deploy on Staging via Release"));
    const row = () => page.locator('.feed article[data-id="' + active.id + '"]');
    await row().getByText("Encrypting…").waitFor();
    assert.equal(await original.evaluate(el => el.value), "");
    assert.equal(await card.count(), 0);
    assert.equal(await field.count(), 0);
    assert.deepEqual(sent, []);
    await page.evaluate(() => window.finishSeal());
    await row().getByText("Sending to Studio…").waitFor();
    await respond({submitted:true});
    assert.deepEqual(sent, [{ id:active.id, binding:"fixture-binding", armor:"sealed-only" }]);
    await row().getByText(/Waiting for Studio to confirm receipt/).waitFor();
    assert.equal(await row().getByText(/Received by|Needs input/).count(), 0);
    active.secret_entry.submitted = true;
    active.needs_input = false;
    bump();
    await page.waitForTimeout(250);
    assert.equal(await card.count(), 0);
    assert.equal(await field.count(), 0);
    assert.equal(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage,
      document.body.innerHTML]).includes("synthetic-only")), false);

    const finish = (state = "installed") => {
      active.secret_entry.state = state;
      active.secret_entry.submitted = false;
      Object.assign(active,{ text:"•••••••• · Saved privately", needs_input:false, notify:false });
      bump();
    };
    finish("sent");
    await row().getByText(/Staging · Receipt status unavailable/).waitFor();
    const receipt = async (state, label) => {
      active.secret_entry.receipt = state;
      active.text = "Gent Secrets · Staging project\n•••••••• · Staging · " + label;
      bump();
      await row().getByText(active.text).waitFor();
      assert.equal(await row().getByText(/Received by|Saved privately/).count(), 0);
      assert.equal(await field.count(), 0);
      assert.equal(sent.length, 1);
    };
    await receipt("waiting", "Awaiting message receipt");
    await receipt("declined", "Delivery declined");
    await receipt("unconfirmed", "Entry window closed · No receipt confirmed");
    await receipt("acknowledged", "Message acknowledged");
    await receiptRow.getByText("Message acknowledged").waitFor();
    assert.equal(await draft.inputValue(),"Keep this draft");
    if (process.env.INBOX_SCREENSHOTS)
      await page.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS, "private-receipt.png")});
    assert.equal(await before.evaluate(row => row.isConnected), true);
    assert.equal(await page.locator('#side-list [title="Needs input"]').getAttribute("aria-current"), "true");
    assert.equal(await page.locator(".thread-back").count(),0);
    assert.ok(await page.locator(".feed").evaluate(feed =>
      feed.scrollHeight - feed.scrollTop - feed.clientHeight <= 2));
    assert.equal(await page.evaluate(() => {
      window.feedMonitor.disconnect();
      return window.hadEmptyFrame;
    }),false);
    await page.evaluate(() => window.gentInbox.desktop.home());
    assert.equal(await page.locator(".private-receipt").count(),0);

    add(120, collector);
    await field.fill("synthetic-only");
    await submit.click();
    await page.evaluate(() => window.failSeal());
    await row().getByText(/Nothing was sent/).waitFor();
    assert.equal(sent.length, 1);
    assert.equal(await field.count(), 0);
    await row().getByRole("button", {name:"Try again"}).click();
    await field.waitFor();
    assert.equal(await field.inputValue(), "");
    await field.fill("synthetic-only");
    await submit.click();
    await page.evaluate(() => window.finishSeal());
    await respond({});
    await row().getByText(/Send unconfirmed/).waitFor();
    assert.equal(await field.count(), 0);
    assert.equal(sent.length, 2);
    finish();
    await row().getByText(/•••••••• · Received by Studio/).waitFor();
    await card.waitFor({ state:"detached" });
    add();
    mismatch = true;
    await card.getByText(/verify this request/).waitFor();
    assert.equal(await field.count(), 0);
    mismatch = false;
    await card.getByText("Check again").click();
    await field.fill("discard");
    const old = await field.elementHandle();
    finish();
    await field.waitFor({state:"detached"});
    assert.equal(await old.evaluate(input => input.value), "");
    // A transient review failure must recover without a click. A new
    // review cannot silently retry an earlier send.
    mismatch = true;
    add();
    await card.getByText(/Checking again automatically/).waitFor();
    const attempts = reviews.length;
    mismatch = false;
    await field.waitFor({timeout:6500});
    assert.equal(reviews.length, attempts + 1);
    assert.equal(sent.length, 2);
    finish();
    await field.waitFor({state:"detached"});
    // A signed card can reach Desktop while the collector is offline.
    // Keep the same row and expose no link or field until reconnected.
    connecting = true;
    add(120, collector);
    await card.getByRole("status").filter({hasText:/secure connection to Studio/}).waitFor();
    const waiting = await card.elementHandle();
    assert.equal(await card.locator("a,button,input").count(), 0);
    assert(!(await card.textContent()).includes(prompt.message));
    const count = reviews.length;
    connecting = false;
    await field.waitFor({timeout:6500});
    assert.equal(await waiting.evaluate(el => el.isConnected),true);
    assert.equal(reviews.length,count + 1);
    assert.equal(await field.inputValue(),"");
    assert.equal(sent.length,2);
    finish();
    await field.waitFor({state:"detached"});
    add(3);
    await field.fill("discard");
    await field.waitFor({state:"detached", timeout:6000});
    await row().getByText(/Expired/).waitFor();
    assert.equal(await row().getByRole("button", {name:"Check again"}).count(), 0);
    assert.equal(sent.length, 2);
    finish("expired");
    add(120, collector);
    const route = {node_name:"Remote", node_id:"remote", program:"/bin/fixture",kind:"shell_input"};
    active.secret_entry.route = route;
    await row().getByText("Send to Remote · /bin/fixture").waitFor();
    assert.equal(await field.inputValue(), "");
    finish();
    await field.waitFor({state:"detached"});

    await page.evaluate(() => {
      window.gent.privateViewerKey = async () => "fixture-key";
      window.gent.openPrivateValue = async (_, armor) => {
        if (armor !== "encrypted-fixture") throw Error();
        return "synthetic-view\nsecond-line";
      };
      Object.defineProperty(navigator, "clipboard", {configurable:true, value:{
        write:async items => {window.copyProof = await (await items[0].getType("text/plain")).text();}
      }});
    });
    add(120, collector);
    active.secret_entry.route = {...route,kind:"shell_output"};
    const viewer = page.locator("dialog.private-view");
    const masked = row().getByLabel("Masked secret");
    await masked.waitFor();
    assert.equal(await masked.inputValue(), "••••••••");
    assert.equal(views.length,0);
    await row().getByRole("button",{name:"Reveal"}).click();
    const visible = viewer.getByLabel("Revealed secret");
    await visible.waitFor();
    const shown = await visible.elementHandle();
    assert.equal(await visible.inputValue(),"synthetic-view\nsecond-line");
    assert(!(await page.locator("body").textContent()).includes("synthetic-view"));
    assert(!(await page.content()).includes("synthetic-view"));
    if (process.env.INBOX_SCREENSHOTS)
      await viewer.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"viewer.png")});
    await viewer.getByRole("button",{name:"Hide"}).click();
    assert.equal(await shown.evaluate(n=>n.value),"");
    await viewer.getByRole("button",{name:"Copy secret to system clipboard"}).click();
    await viewer.getByText(/Copied to the system clipboard/).waitFor();
    assert.equal(await page.evaluate(()=>window.copyProof),"synthetic-view\nsecond-line");
    assert.equal(await viewer.getByLabel("Masked secret").inputValue(),"••••••••");
    assert.equal(views.length,1);
    await viewer.getByRole("button",{name:"Reveal"}).click();
    await visible.waitFor();
    await page.evaluate(() => dispatchEvent(new Event("blur")));
    await viewer.waitFor({state:"detached"});
    assert.equal(await masked.inputValue(), "••••••••");
    assert.equal(sent.length,2);
    finish();
    console.log("PASS private command destination, viewer, multiline reveal, masking, copy and blur");
    console.log("PASS private mouse press, clearing, single submission, delayed and missing receipts, destination change, automatic review retry, competing answer and expiry");
  }
  return { handle, test };
}
