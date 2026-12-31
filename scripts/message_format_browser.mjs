// Exercise the real Desktop composer and feed in the isolated paired cluster.
import assert from "node:assert/strict";
import path from "node:path";

export async function messageFormatting(page, dragCopy) {
  const draft = page.locator(".compose-bar textarea");
  await draft.fill("strong");
  await draft.selectText();
  await draft.press("Control+b");
  assert.equal(await draft.inputValue(), "**strong**");
  await draft.press("Control+b");
  assert.equal(await draft.inputValue(), "strong");

  const requests = [];
  page.on("request", r => { if (r.url().includes("fixture.example")) requests.push(r.url()); });
  await page.evaluate(() => {
    window.openedLinks = [];
    window.gent.openMessageLink = async url => { window.openedLinks.push(url); };
  });
  const code = 'fn main() {\n    println!("Hello, #qa");\n}\n';
  const body = [
    "## Release check",
    "**Build finished** on _Linux_. __Ready__ for ~~two~~ three nodes. See #qa.",
    "",
    "> Review the [release notes](https://fixture.example/notes) before deploying.",
    "",
    "- Read `#qa` and ||hidden details||",
    "- Visit https://fixture.example/build_(3)?ok=true#qa. More at example.org.",
    "",
    "```rust", code + "```", "",
    "| Node | Result |", "| --- | --- |", "| Builder | Passed |",
    "",
    '<img src="https://fixture.example/tracker"> ![Run chart](https://fixture.example/chart.png)',
  ].join("\n");
  await draft.fill(body);
  for (const mode of ["drop","paste"]) {
    await draft.evaluate((input,mode) => {
      const data = new DataTransfer();
      data.items.add(new File(["example"], mode === "drop" ? "report.txt" : "capture.png",
        {type:mode === "drop" ? "text/plain" : "image/png"}));
      input.dispatchEvent(mode === "drop"
        ? new DragEvent("drop",{bubbles:true,cancelable:true,dataTransfer:data})
        : new ClipboardEvent("paste",{bubbles:true,cancelable:true,clipboardData:data}));
    }, mode);
  }
  assert.equal(await page.locator(".compose-box .attachment").count(),2);
  assert.equal(await draft.inputValue(), body);
  await draft.press("Enter");
  const row = page.locator(".feed .post:not(.outgoing-row)").filter({hasText:"Release check"});
  const text = row.locator(".post-text");
  await text.waitFor();
  assert.equal(await row.locator(".attachment").count(), 2);
  for (const selector of ["h2","strong","em","s","u","blockquote","ul","table","pre .hljs-keyword","pre .hljs-string"]) {
    assert.ok(await text.locator(selector).count(), selector);
  }
  assert.equal(await text.locator("pre code").textContent(),code);
  assert.equal(await text.locator(".ib-inline").count(),1);
  assert.equal(await text.locator("img,iframe").count(),0);
  assert.equal(await text.locator("code .ib-inline").count(),0);
  const spoiler = text.getByRole("button",{name:"Reveal spoiler"});
  await spoiler.click();
  assert.equal(await text.locator(".md-spoiler").innerText(),"hidden details");
  await text.locator(".md-spoiler").click();
  const url = text.getByRole("link", {name:"https://fixture.example/build_(3)?ok=true#qa",exact:true});
  assert.equal(await text.getByRole("link",{name:"example.org"}).getAttribute("title"),"https://example.org/");
  await url.click();
  assert.deepEqual(await page.evaluate(() => window.openedLinks),["https://fixture.example/build_(3)?ok=true#qa"]);
  const notes = text.getByRole("link",{name:"release notes"});
  await notes.press("Enter");
  const dialog = page.getByRole("dialog",{name:"Open external link"});
  await dialog.getByText("https://fixture.example/notes").waitFor();
  await dialog.getByText("Cancel").click();
  assert.equal(await page.evaluate(() => window.openedLinks.length),1);
  await notes.click();
  await dialog.getByText("Open in browser").click();
  assert.equal(await page.evaluate(() => window.openedLinks.at(-1)),"https://fixture.example/notes");
  await url.click({button:"right"});
  await page.getByRole("menuitem",{name:"Copy link"}).click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()),"https://fixture.example/build_(3)?ok=true#qa");
  await text.getByRole("button",{name:"Copy code"}).click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()),code);
  await text.locator("strong").first().click({button:"right"});
  await page.getByRole("menuitem",{name:"Copy as Markdown"}).click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()),body);
  await dragCopy(page, text, "Build finished");
  await page.evaluate(() => getSelection().removeAllRanges());
  for (const colorScheme of ["dark","light"]) {
    await page.emulateMedia({colorScheme});
    await page.waitForFunction(s => document.documentElement.dataset.theme === s,colorScheme);
    assert.equal(await text.evaluate(el => el.scrollWidth<=el.clientWidth+1 &&
      getComputedStyle(el.querySelector(".hljs-keyword")).color !== getComputedStyle(el.querySelector("pre code")).color), true);
    const contrast = await text.evaluate(el => {
      const luminance = color => color.match(/\d+/g).slice(0,3).reduce((sum,v,i) => {
        const n = Number(v)/255;
        const linear = n <= .04045 ? n/12.92 : ((n+.055)/1.055)**2.4;
        return sum + linear * [.2126,.7152,.0722][i];
      },0);
      const bg = luminance(getComputedStyle(el.querySelector(".md-block")).backgroundColor);
      return Math.min(...[...el.querySelectorAll("pre code, pre code span")].map(span => {
        const fg = luminance(getComputedStyle(span).color);
        return (Math.max(bg,fg)+.05)/(Math.min(bg,fg)+.05);
      }));
    });
    assert.ok(contrast >= 4.5, colorScheme + " code contrast " + contrast);
    if (process.env.INBOX_SCREENSHOTS)
      await row.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"message-"+colorScheme+".png")});
  }
  await row.locator(".post-tools").getByRole("button",{name:"Reply",exact:true}).click();
  await row.locator(".md-block .hljs-keyword").first().waitFor();
  const preview = page.locator(".compose-box .reply-excerpt");
  assert.match(await preview.textContent(),/^You · Release check Build finished/);
  assert.match(await preview.textContent(),/\[spoiler\]/);
  assert.doesNotMatch(await preview.textContent(),/hidden details|fixture\.example|https?:/);
  await draft.fill("Can you verify the other two nodes?");
  if (process.env.INBOX_SCREENSHOTS) {
    for (const colorScheme of ["dark","light"]) {
      await page.emulateMedia({colorScheme});
      await page.waitForFunction(s => document.documentElement.dataset.theme === s,colorScheme);
      await page.locator(".compose-box").screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"reply-"+colorScheme+".png")});
    }
  }
  await page.getByRole("button",{name:"Cancel reply"}).click();
  assert.deepEqual(requests,[]);
  console.log("Rich messages, external link review, copy, code, attachments and inline reply rendering passed");
}
