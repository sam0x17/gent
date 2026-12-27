import assert from "node:assert/strict";

// The fixture returns pages newest first, with open questions and completed
// ones fetched independently. All messages use the same timestamp.
export async function checkTimeline(page, mobile, post) {
  const add = (name, parent) => {
    const m = post(name);
    Object.assign(m, {notify:false, fields:[], needs_input:m.seq % 2 === 0});
    if (parent) Object.assign(m, {thread:parent.id, reply_to:parent.id, question:false, needs_input:false});
    return m;
  };
  const roots = Array.from({length:32}, (_,i) => add("Question " + i));
  const last = roots.at(-1);
  const replies = Array.from({length:16}, (_,i) => add("Reply " + i, last));
  const box = page.locator(mobile ? ".ib-list" : ".feed");
  const item = (box,m) => box.locator('[data-id="' + m.id + '"]');
  const ids = box => box.locator(":scope > [data-id]").evaluateAll(rows => rows.map(r => r.dataset.id));
  const atBottom = async box => {
    assert(await box.evaluate(b => b.clientHeight > 0 && b.scrollTop > 0 &&
      b.scrollHeight - b.scrollTop - b.clientHeight <= 2), "expected newest message in view");
  };
  const channel = async pending => {
    if (mobile) await page.getByRole("button",{name:pending ? "Needs input" : "#all-messages", exact:true}).click();
    else await page.evaluate(p => window.gentInbox.desktop.channel(p ? {pending:true} : {}), pending);
  };
  await channel(true);
  await item(box,roots[0]).waitFor();
  assert.deepEqual(await ids(box), roots.map(m => m.id));
  await atBottom(box);
  await channel(false);
  const earlier = box.getByRole("button",{name:mobile ? "Older threads" : "Earlier messages"});
  await earlier.waitFor();
  assert.deepEqual(await ids(box), roots.slice(-20).map(m => m.id));
  await atBottom(box);
  await box.evaluate(b => { b.scrollTop = 0; });
  const anchor = item(box,roots[12]);
  const y = (await anchor.boundingBox()).y;
  await earlier.click();
  await item(box,roots[0]).waitFor();
  assert(Math.abs((await anchor.boundingBox()).y - y) <= 2, "loading history moved the reader");
  const latest = add("New while reading");
  await item(box,latest).waitFor();
  assert(Math.abs((await anchor.boundingBox()).y - y) <= 2, "arrival moved the reader");
  await box.evaluate(b => { b.scrollTop = b.scrollHeight; });
  const live = add("New at bottom");
  await item(box,live).waitFor();
  await atBottom(box);
  await box.evaluate(b => { b.scrollTop -= 100; });
  const before = await box.evaluate(b => b.scrollTop);
  await item(box,last).locator(mobile ? "button" : ".thread-link").first().click();
  const thread = page.locator(mobile ? ".ib-thread" : ".thread-feed");
  await item(thread,replies.at(-1)).waitFor();
  assert.deepEqual(await ids(thread), [last,...replies].map(m => m.id));
  await atBottom(thread);
  await page.locator(mobile ? ".ib-back" : ".thread-back").click();
  await item(box,live).waitFor();
  assert(Math.abs(await box.evaluate(b => b.scrollTop) - before) <= 2, "Back lost reading position");
  console.log(mobile ? "Paired" : "Desktop", "Inbox order, earlier pages, scroll retention, live arrivals and thread end passed");
}
