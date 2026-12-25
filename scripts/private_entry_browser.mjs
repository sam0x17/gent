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
  let active;
  const sent = [], reviews = [];
  function handle(req) {
    if (req.secret_review) {
      reviews.push(req.secret_review.id);
      assert.equal(req.secret_review.id, active.id);
      const { expires_at, ...ready } = active.secret_entry;
      return { ready:{ ...ready, public_key:"fixture", recipient:active.mismatch ? collector : recipient },
        binding:"fixture-binding", prompt, expires_at };
    }
    sent.push(req.secret_submit);
    return {};
  }
  async function test(page, mobile, post, bump) {
    const field = page.locator('.feed input[type=password]');
    const card = page.locator(".feed .private-entry");
    const add = (seconds = 120) => {
      active = post("Gent Secrets · Staging project");
      Object.assign(active, { fields:[], secret_entry:{ state:"pending", purpose:"Staging project",
        request_id:randomUUID(), expires_at:Math.floor(Date.now()/1000)+seconds, collector, recipient } });
    };
    if (!mobile) await page.evaluate(() => {
      window.gent.sealEntry = async (key, value) => {
        if (key !== "fixture" || value !== "synthetic-only") throw Error();
        return "sealed-only";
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

    const submit = card.getByRole("button", {name:"Encrypt and send"});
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
    await field.fill("synthetic-only");
    await field.press("Enter");
    assert.deepEqual(sent, []);
    await submit.click();
    await card.getByText(/Awaiting confirmation/).waitFor();
    assert.deepEqual(sent, [{ id:active.id, binding:"fixture-binding", armor:"sealed-only" }]);
    assert.equal(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage,
      document.body.innerHTML]).includes("synthetic-only")), false);

    const finish = () => {
      active.secret_entry.state = "installed";
      Object.assign(active,{ text:"•••••••• · Saved privately", needs_input:false, notify:false });
      bump();
    };
    finish();
    await card.waitFor({ state:"detached" });
    add();
    active.mismatch = true;
    await card.getByText(/verify this request/).waitFor();
    assert.equal(await field.count(), 0);
    active.mismatch = false;
    await card.getByText("Check again").click();
    await field.fill("discard");
    const old = await field.elementHandle();
    finish();
    await field.waitFor({state:"detached"});
    assert.equal(await old.evaluate(input => input.value), "");
    add(3);
    await field.fill("discard");
    await field.waitFor({state:"detached", timeout:6000});
    assert.equal(sent.length, 1);
    console.log("PASS inline review, clearing, single submission, destination change, competing answer and expiry");
  }
  return { handle, test };
}
