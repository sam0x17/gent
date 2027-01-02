import assert from "node:assert/strict";

// Answer twice without leaving Needs input. The first reply must settle
// into history as soon as newer messages arrive, even before navigation.
export async function checkAnswerOrder(page, post, messages, minute) {
  const feed = page.locator("#inbox .feed");
  const ask = text => Object.assign(post(text), {notify:false, read:true});
  const row = m => feed.locator('.post[data-id="' + m.id + '"]');
  const order = () => feed.locator(":scope > .post .post-text").allTextContents();
  const load = () => page.evaluate(() => window.gentInbox.load());
  const visit = pending => page.evaluate(p =>
    window.gentInbox.desktop.channel(p ? {pending:true} : {}), pending);
  async function answer(m, choice) {
    await row(m).locator(".inline-choices").getByText(choice, {exact:true}).click();
    await feed.locator(".post:not(.outgoing-row) .post-text").getByText(choice, {exact:true}).waitFor();
    await load();
  }
  minute(37);
  const first = ask("First question");
  await visit(true);
  minute(38);
  await answer(first, "No");
  const reply = messages[0];
  assert.equal(reply.reply_to, first.id);
  minute(41);
  const middle = Object.assign(ask("Completed request"), {needs_input:false,fields:[]});
  minute(46);
  const next = Object.assign(ask("Second question"), {thread:first.thread, reply_to:reply.id});
  await load();
  const history = [first.text, "No", middle.text, next.text];
  assert.deepEqual(await order(), history);
  minute(48);
  await answer(next, "Yes");
  history.push("Yes");
  assert.deepEqual(await order(), history);
  // A partial read may temporarily omit an accepted reply. The retained
  // copy belongs in the same position, including when it reappears.
  const index = messages.indexOf(reply);
  messages.splice(index, 1);
  await load();
  assert.deepEqual(await order(), history);
  messages.splice(index, 0, reply);
  // The clock can tie. A later sequence still goes after the answer.
  const latest = ask("New open question");
  await load();
  history.push(latest.text);
  assert.deepEqual(await order(), history);
  await visit(false);
  await visit(true);
  assert.deepEqual(await order(), history);
  console.log("Needs input kept two answers in timestamp order before and after navigation");
}

// Hold the foreground read so only data obtained in the background can
// satisfy the first paint. No polling timer or second click can help.
export async function checkBackgroundQuestions(page, post) {
  const ask = text => Object.assign(post(text), {notify:false});
  const channel = pending => page.evaluate(p => window.gentInbox.desktop.channel(p ? {pending:true} : {}), pending);
  const row = m => page.locator('.feed .post[data-id="' + m.id + '"]');
  const badge = page.locator("#side-list [data-pending] .badge");
  const before = ask("First question");
  await channel(true);
  await row(before).waitFor();
  await channel(false);
  await page.evaluate(async () => {
    window.pauseInboxTimer = true;
    window.gentInbox.desktop.idle();
    await window.gentInbox.desktop.sync(await window.mock({action:{kind:"revision"}}));
    const send = window.gent.send;
    window.restoreQuestionReads = () => { window.gent.send = send; };
    window.gent.send = async packet => {
      if (packet.request?.action?.kind !== "settings" || !window.holdSettings) return send(packet);
      const result = await window.mock(packet.request);
      await new Promise(resolve => { window.releaseSettings = resolve; });
      dispatchEvent(new CustomEvent("gent-message", {
        detail:{page:"inbox", ticket:packet.ticket, result},
      }));
    };
  });
  const checkBadge = n => page.waitForFunction(n =>
    document.querySelector("#side-list [data-pending] .badge")?.textContent === String(n), n);
  await checkBadge(1);
  const second = ask("Question behind a page of chatter");
  for (let i=0; i<22; i++) Object.assign(ask("Update " + i), {needs_input:false,question:false,fields:[]});
  await page.evaluate(() => window.changed());
  await checkBadge(2);
  const firstPaint = async m => {
    const ids = await page.evaluate(() => {
      window.holdSettings = true;
      document.querySelector("#side-list [data-pending]").click();
      return [...document.querySelectorAll(".feed .post")].map(row => row.dataset.id);
    });
    assert(ids.includes(m.id), "missing on first paint: " + m.text);
    await page.waitForFunction(() => !!window.releaseSettings);
  };
  const release = async () => {
    await page.evaluate(() => {
      window.holdSettings = false;
      window.releaseSettings();
      delete window.releaseSettings;
    });
    await page.locator('#refresh[aria-busy="false"]').waitFor();
  };
  await firstPaint(second);
  await release();
  await channel(false);
  await page.evaluate(() => dispatchEvent(new CustomEvent("gent-message",{detail:{visible:false}})));
  const hidden = ask("While the window is hidden");
  await page.evaluate(() => window.changed());
  await checkBadge(3);
  assert.equal(hidden.read,false);
  await page.evaluate(() => dispatchEvent(new CustomEvent("gent-message",{detail:{visible:true}})));
  await firstPaint(hidden);
  // A newer change must reach an already open view during a slow refresh.
  const newest = ask("During a slow foreground read");
  await page.evaluate(() => window.changed());
  await checkBadge(4);
  assert.equal(await row(newest).count(),1);
  await release();
  assert.equal(await row(newest).count(),1);
  assert.equal(await badge.textContent(),"4");
  // Switching tabs leaves the previous feed mounted. Its draft should
  // survive, but the next visit must show the newly counted question.
  await row(second).getByRole("button",{name:"Reply",exact:true}).click();
  const draft = page.locator(".compose-bar textarea");
  await draft.fill("Unsent notes");
  await page.evaluate(() => document.getElementById("tab-dashboard").click());
  const away = ask("Arrived on another tab");
  await page.evaluate(() => window.changed());
  await page.waitForFunction(() => document.querySelector("#tab-inbox .badge")?.textContent === "5");
  const visible = await page.evaluate(id => {
    window.holdSettings = true;
    document.getElementById("tab-inbox").click();
    return !!document.querySelector('.feed .post[data-id="' + id + '"]');
  },away.id);
  assert(visible,"a mounted feed hid the cached question on return");
  assert.equal(await draft.inputValue(),"Unsent notes");
  await page.waitForFunction(() => !!window.releaseSettings);
  await release();
  await page.evaluate(() => { window.restoreQuestionReads(); window.pauseInboxTimer = false; });
  console.log("Needs input first paint, hidden window and late foreground read passed");
}

// Keep the write outstanding while navigating and refreshing. Don't use a
// timing threshold: every visible change must precede the save receipt.
async function checkTriage(page, question, open, count, channel) {
  const flag = question.locator(".completion");
  const pending = page.locator("#side-list [data-pending] .badge");
  const toggle = () => flag.evaluate(node => node.click());
  await page.evaluate(async () => {
    window.pauseInboxTimer = true;
    window.gentInbox.desktop.idle();
    await window.gentInbox.desktop.sync(await window.mock({action:{kind:"revision"}}));
    const send = window.gent.send;
    const timer = window.setTimeout;
    let deferred;
    window.triageCalls = [];
    window.gent.send = async packet => {
      const a = packet.request?.action;
      if (!a) return send(packet);
      window.triageCalls.push(a.kind);
      if (a.kind === "handle") {
        const result = await new Promise(resolve => { window.finishTriage = resolve; });
        delete window.finishTriage;
        if (result === "peer") {
          const receipt = await window.mock(packet.request);
          await window.mock({action:{...a, handled:!a.handled}});
          // Deliver the previous refusal's delayed refresh while a newer
          // read is collecting the peer edit. It must not cancel that read.
          const newer = window.gentInbox.load();
          window.setTimeout = timer;
          deferred?.();
          await newer;
          dispatchEvent(new CustomEvent("gent-message", {
            detail:{page:"inbox", ticket:packet.ticket, result:receipt},
          }));
          return;
        }
        if (result !== true) {
          if (result === "Fixture refused handling") {
            window.setTimeout = (fn, delay, ...args) => {
              if (delay !== 24) return timer(fn, delay, ...args);
              deferred = () => fn(...args);
            };
          }
          dispatchEvent(new CustomEvent("gent-message", {
            detail:{page:"inbox", ticket:packet.ticket, error:result},
          }));
          return;
        }
      }
      return send(packet);
    };
    window.endTriage = () => {
      window.setTimeout = timer;
      window.gent.send = send;
      window.pauseInboxTimer = false;
    };
  });
  const finish = async result => {
    await page.waitForFunction(() => !!window.finishTriage);
    await page.evaluate(value => window.finishTriage(value), result);
  };
  const displayed = async (handled, saving) => {
    assert.equal(await flag.isChecked(), handled);
    assert.equal(await flag.getAttribute("aria-busy"), String(saving));
    assert.equal(await question.locator(".handling-status").textContent(), saving ? "Saving…" : "");
    assert.equal(await question.locator(".attention").count(), Number(!handled));
    assert.equal(await question.evaluate(row => !!row.parentElement.querySelector(
      '[data-id="' + row.dataset.id + '"] ~ .ib-section')), handled);
    assert.equal(await pending.textContent(), String(count - Number(handled)));
    assert.equal(await page.locator("#tab-inbox .badge").textContent(), String(count - Number(handled)));
  };
  await displayed(false, false);
  await toggle();
  await displayed(true, true);
  assert.equal(open.needs_input, true);
  await finish("Inbox busy. Try again.");
  await page.waitForFunction(() => !!window.finishTriage);
  await displayed(true, true);
  await finish(true);
  await question.locator('.completion[aria-busy="false"]').waitFor();
  await page.evaluate(() => window.changed());
  await page.waitForFunction(() => window.triageCalls.includes("revision"));
  await displayed(true, false);
  const calls = await page.evaluate(() => window.triageCalls);
  assert.equal(calls.filter(k => k === "handle").length, 2);
  assert(!calls.some(k => ["settings","activity","overview"].includes(k)), calls.join(","));
  await toggle();
  await displayed(false, true);
  await channel(false);
  await channel(true);
  await question.waitFor();
  await displayed(false, true);
  await finish("Fixture refused handling");
  await page.locator("#inbox .error").filter({hasText:"Fixture refused handling"}).waitFor();
  await displayed(true, false);
  await toggle();
  await finish("peer");
  await question.locator('.completion[aria-busy="false"]').waitFor();
  await displayed(true, false);
  await page.evaluate(() => window.endTriage());
  console.log("Desktop optimistic handling, counts, busy retry, stale navigation, rollback and peer edits passed");
}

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
  const replies = Array.from({length:23}, (_,i) => add("Reply " + i, last));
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
  const grouped = () => [false,true].flatMap(open => [
    ...roots.filter(m => m.needs_input === open),
    ...(!mobile && last.needs_input === open ? replies : []),
  ].map(m => m.id));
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
    const lastControl = item(box,last).getByRole("checkbox", {name:"Handled",exact:true});
    for (const handled of [false,true]) {
      await lastControl.setChecked(handled);
      await item(box,last).locator('.completion[aria-busy="false"]').waitFor();
      assert.deepEqual(await ids(box), grouped());
      assert.equal(await box.locator(".completion").count(), roots.length);
    }
    const open = roots.find(m => m.needs_input);
    const control = item(box,open).getByRole("checkbox", {name:"Handled",exact:true});
    await checkTriage(page, item(box,open), open, roots.filter(m => m.needs_input).length, channel);
    await box.locator('[data-id="' + open.id + '"] ~ .ib-section').waitFor();
    assert.equal(open.needs_input, false);
    assert.deepEqual(await ids(box), grouped());
    await control.uncheck();
    await item(box,open).locator('.completion[aria-busy="false"][aria-checked="false"]').waitFor();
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
