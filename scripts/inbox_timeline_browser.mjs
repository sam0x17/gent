import assert from "node:assert/strict";

// The fixture returns pages newest first, with open questions and completed
// ones fetched independently. All messages use the same timestamp.
export async function checkTimeline(page, mobile, post) {
  const add = (name, parent) => {
    const m = post(name);
    Object.assign(m, {notify:false, fields:[], needs_input:m.seq % 2 === 0});
    if (parent) Object.assign(m, {thread:parent.thread, reply_to:parent.id, question:false, needs_input:false,
      parent:{id:parent.id, name:parent.name, seq:parent.seq, text:parent.text, user:parent.user}});
    return m;
  };
  const roots = Array.from({length:47}, (_,i) => add("Question " + i));
  const last = roots.at(-1);
  last.needs_input = false;
  const replies = Array.from({length:16}, (_,i) => add("Reply " + i, last));
  const box = page.locator(mobile ? ".ib-list" : ".feed");
  const item = (box,m) => box.locator('[data-id="' + m.id + '"]');
  const ids = box => box.locator(":scope > [data-id]").evaluateAll(rows => rows.map(r => r.dataset.id));
  const atBottom = async box => {
    assert(await box.evaluate(b => b.clientHeight > 0 && b.scrollTop > 0 &&
      b.scrollHeight - b.scrollTop - b.clientHeight <= 2), "expected newest message in view");
  };
  const channel = async pending => {
    if (mobile) {
      const name = pending ? "Needs input" : "#all-messages";
      await page.getByRole("button",{name, exact:true}).click();
      await page.getByRole("button",{name, exact:true, pressed:true}).waitFor();
    } else await page.evaluate(p => window.gentInbox.desktop.channel(p ? {pending:true} : {}), pending);
  };
  const earlier = box.getByRole("button",{name:mobile ? "Older threads" : "Earlier messages"});
  const grouped = () => [false,true].flatMap(open =>
    roots.filter(m => m.needs_input === open).map(m => m.id));
  await channel(true);
  await box.locator(".ib-section").first().waitFor();
  // No manual page expansion, including with more than one page of
  // open questions and more than one page of historical questions.
  await item(box,roots[0]).waitFor({state:"attached"});
  assert.equal(await earlier.count(),0);
  await atBottom(box);
  assert.deepEqual(await ids(box), grouped());
  assert.deepEqual(await box.locator(".ib-section").allTextContents(), ["Handled", "Needs input"]);
  if (!mobile) {
    const open = roots.find(m => m.needs_input);
    const control = item(box,open).getByRole("checkbox", {name:"Handled",exact:true});
    await control.check();
    await item(box,open).locator('.completion[aria-busy="false"][aria-checked="true"]').waitFor();
    await box.locator('[data-id="' + open.id + '"] ~ .ib-section').waitFor();
    assert.equal(open.needs_input, false);
    assert.deepEqual(await ids(box), grouped());
    await control.uncheck();
    await box.locator('.ib-section ~ .ib-section + .post[data-id="' + open.id + '"]').waitFor();
    assert.equal(open.needs_input, true);
    assert.deepEqual(await ids(box), grouped());
  }
  await channel(false);
  await box.locator(".ib-section").first().waitFor({state:"detached"});
  await earlier.waitFor();
  assert.equal(await box.locator(".ib-section").count(), 0);
  const timeline = mobile ? roots : [...roots,...replies];
  assert.deepEqual(await ids(box), timeline.slice(-20).map(m => m.id));
  await atBottom(box);
  await earlier.scrollIntoViewIfNeeded();
  await box.evaluate(b => { b.scrollTop = 0; });
  const anchor = item(box,timeline.at(-20));
  const y = (await anchor.boundingBox()).y;
  assert(y >= (await box.boundingBox()).y, "history anchor was offscreen before loading");
  await earlier.click();
  await item(box,timeline.at(-40)).waitFor();
  assert(Math.abs((await anchor.boundingBox()).y - y) <= 2, "loading history moved the reader");
  const latest = add("New while reading");
  await item(box,latest).waitFor();
  assert(Math.abs((await anchor.boundingBox()).y - y) <= 2, "arrival moved the reader");
  await box.evaluate(b => { b.scrollTop = b.scrollHeight; });
  const live = add("New at bottom");
  await item(box,live).waitFor();
  await atBottom(box);
  await page.mouse.move(480, 440);
  await page.waitForTimeout(600);
  // This item is on the loaded page, above the visible rows. The oldest
  // question may have been in view while we flipped its Handled state.
  assert.equal(roots.at(-15).read, false, "mixed feed cleared offscreen questions");
  if (!mobile) {
    assert.equal(replies.at(-1).read, true, "visible inline reply was not read");
    const old = roots[0];
    const response = add("About that first question",old);
    const quote = item(box,response).locator(".quote");
    await quote.waitFor();
    assert.match(await quote.innerText(),/Question 0/);
    assert.equal(await item(box,old).count(),0);
    const before = await box.evaluate(b => b.scrollTop);
    await quote.click();
    await box.locator('.located[data-id="' + old.id + '"]').waitFor();
    assert.ok(await item(box,old).evaluate(n => n.getBoundingClientRect().top < n.parentElement.getBoundingClientRect().bottom));
    assert.equal(await item(box,response).count(),1);
    assert.equal(await page.locator(".thread-feed,.thread-link,.thread-back").count(),0);
    await page.locator("#go-back").click();
    await item(box,response).waitFor();
    await page.locator('#refresh[aria-busy="false"]').waitFor();
    assert(Math.abs(await box.evaluate(b => b.scrollTop) - before) <= 2, "Back lost the reply");
    console.log("Desktop inline replies, pagination, older references, Back and live scroll retention passed");
    return;
  }
  assert(replies.every(m => !m.read), "a collapsed thread was marked read");
  await box.evaluate(b => { b.scrollTop -= 100; });
  const before = await box.evaluate(b => b.scrollTop);
  await item(box,last).locator("button").first().click();
  const thread = page.locator(".ib-thread");
  await item(thread,replies.at(-1)).waitFor();
  assert.deepEqual(await ids(thread), [last,...replies].map(m => m.id));
  await atBottom(thread);
  await page.waitForTimeout(700);
  assert(replies.every(m => m.read), "reaching the end should read through this thread");
  await page.locator(".ib-back").click();
  await item(box,live).waitFor();
  assert(Math.abs(await box.evaluate(b => b.scrollTop) - before) <= 2, "Back lost reading position");
  console.log("Paired Inbox order, earlier pages, scroll retention, live arrivals and thread end passed");
}
