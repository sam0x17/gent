import { privateFixture } from "./private_entry_browser.mjs";
import { ownerProfile } from "./owner_profile_browser.mjs";
import { messageFormatting } from "./message_format_browser.mjs";
import { checkAnswerOrder, checkBackgroundQuestions, checkTimeline } from "./inbox_timeline_browser.mjs";
// Optional end-to-end tests run by smoke_inbox.py --browser. Install
// playwright-core outside the repository and set NODE_PATH and CHROME.
import { createRequire } from "node:module";
import fs from "node:fs";
import assert from "node:assert/strict";
import path from "node:path";
import { randomUUID } from "node:crypto";
const { chromium } = createRequire(import.meta.url)("playwright-core");
const browser = await chromium.launch({ executablePath: process.env.CHROME });
const inboxCog = page => page.locator(".toolbar").getByRole("button", { name: "Inbox settings", exact: true });

async function paired() {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch:true });
  const key = fs.readFileSync(process.argv[3], "utf8").trim();
  const base = "http://127.0.0.1:" + process.argv[2];
  page.setDefaultTimeout(4200);
  page.on("pageerror", (e) => console.log("page error", e.message));
  page.on("console", (m) => {
    if (m.type() === "error") console.log(m.text());
  });
  const find = (name) => page.getByRole("button", { name, exact: true });
  const click = async (name) => await find(name).first().click();
  const snap = async (name) => {
    if (process.env.INBOX_SCREENSHOTS)
      await page.screenshot({ path: path.join(process.env.INBOX_SCREENSHOTS, name + ".png") });
  };

  // Alerts from other fixture posts can overlap the next row on a phone.
  // Exercise the real dismissal control before trying to click through it.
  const dismiss = page.locator(".ib-alert").getByRole("button", {name:"Dismiss"});
  await page.addLocatorHandler(dismiss, () => dismiss.click(), {noWaitAfter:true});
  await page.goto(base);
  await page.locator("input[type=password]").fill(key);
  await click("Connect");
  await click("Needs input");
  await page.getByRole("button", { name: "Needs input", exact: true, pressed: true }).waitFor();
  assert.equal(await find("#all-messages").getAttribute("aria-pressed"), "false");
  await page.locator(".ib-list button").filter({ hasText: "Run tests?" }).filter({hasText:"Needs input"}).click();
  await find("No").first().waitFor();
  const question = page.locator(".ib-thread article[data-active=true]");
  await question.locator(".unread-dot[hidden]").waitFor({state:"attached"});
  assert.equal(await question.locator(".reply-excerpt").innerText(),"Run tests?");
  assert.equal(await question.locator("textarea").getAttribute("aria-describedby"),"reply-details");
  assert.equal(await question.getByRole("img", {name:"Read",exact:true}).count(),0);
  assert.equal((await question.locator(".message-flags").innerText()).includes("👀"),false);
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const writes = [];
  const delay = async route => {
    const action = route.request().postDataJSON()?.action;
    if (action?.kind === "react") {
      writes.push(action.reaction);
      await gate;
    }
    await route.continue();
  };
  await page.route("**/api", delay);
  const toggle = question.getByRole("button", {name:"React",exact:true});
  assert.equal(await question.locator(".reactions button:visible").count(),0);
  for (const name of ["thumbs up","100","check mark"]) {
    await toggle.tap();
    assert.equal(await question.locator(".reactions button:visible").count(),3);
    await question.getByRole("button", {name:"React with " + name}).tap();
    assert.equal(await question.locator(".reactions button:visible").count(),1);
  }
  assert.equal(await question.locator('.reactions [aria-pressed=true]').innerText(), "✅");
  release();
  await question.locator('.reactions[aria-busy=false] [data-emoji="✅"][aria-pressed=true]').waitFor();
  await page.unroute("**/api", delay);
  assert.deepEqual(writes, ["👍", "✅"]);
  assert.equal(await question.getByRole("checkbox", {name:"Handled"}).isChecked(), false);
  assert.equal(await find("No").first().isEnabled(), true);
  await snap("phone");
  await find("Mark unread").first().waitFor();
  await find("Mark unread").first().click();
  await find("Mark read").first().waitFor();
  await page.waitForTimeout(500);
  assert.equal(await find("Mark read").count(),1);
  assert.equal(await question.locator(".unread-dot").isVisible(),true);
  assert.equal(await question.locator('.reactions [aria-pressed=true]').innerText(),"✅");
  let submit;
  const wait = new Promise(done => { submit = done; });
  const holdReply = async route => {
    if (route.request().postDataJSON().action?.kind === "reply") await wait;
    await route.continue();
  };
  await page.route("**/api", holdReply);
  await find("No").first().dblclick();
  const local = page.locator(".ib-thread .outgoing-row");
  await local.getByText("No", {exact:true}).waitFor();
  assert.equal(await page.locator("#inbox").evaluate(box => box.inert), false);
  const questionId = await question.getAttribute("data-id");
  await click("‹ Back");
  await page.locator('.ib-thread-tile[data-id="' + questionId + '"] > button').click();
  await local.getByText("No", {exact:true}).waitFor();
  submit();
  await local.waitFor({state:"detached"});
  await page.unroute("**/api", holdReply);
  await page.getByText("Answered", { exact: true }).first().waitFor();
  await click("‹ Back");
  await page.locator(".ib-list button").filter({hasText:"Run tests?"}).filter({hasText:"Handled"}).first().waitFor();
  await page.locator(".ib-list button").filter({ hasText: "Review build files." }).first().click();
  const picker = page.locator("input[type=file]");
  await picker.nth(0).setInputFiles([]);
  assert.equal(await page.locator(".ib-file").count(), 0);
  await picker
    .nth(0)
    .setInputFiles({ name: "bad.exe", mimeType: "application/octet-stream", buffer: Buffer.from("ignored") });
  await page.getByText(/requires a different type/).waitFor();
  await picker
    .nth(0)
    .setInputFiles({ name: "report.txt", mimeType: "text/plain", buffer: Buffer.from("report") });
  const png = (n) => ({ name: "image" + n + ".png", mimeType: "image/png", buffer: Buffer.alloc(250000, n) });
  await picker.nth(1).setInputFiles([1, 2, 3, 4].map(png));
  await page.getByText(/exceeds the file count/).waitFor();
  await click("Remove");
  await click("Remove");
  await click("Remove");
  await picker
    .nth(0)
    .setInputFiles({ name: "report.txt", mimeType: "text/plain", buffer: Buffer.from("report") });
  await page.getByRole("radio", { name: "No" }).check();
  await snap("form");
  let failed = false;
  await page.route("**/api", async (route) => {
    const body = route.request().postDataJSON();
    if (body.chunk?.offset > 0 && !failed) {
      failed = true;
      await route.fulfill({ json: { error: "Upload interrupted" } });
      return;
    }
    await route.continue();
  });
  await click("Send answers");
  await local.getByText(/Upload interrupted/).waitFor();
  await local.getByRole("button", {name:"Retry"}).click();
  await local.waitFor({state:"detached"});
  await page
    .getByText(/Rerun\? — No/)
    .first()
    .waitFor();
  await click("Inbox settings");
  await page.getByLabel("Catch all questions").check();
  await page.getByRole("combobox", { name: "Connected chats" }).waitFor();
  await page.waitForTimeout(300);
  await snap("settings");
  await click("Delete chat tag…");
  const confirmation = page.getByRole("dialog", { name: "Delete #builder?" });
  await confirmation.waitFor();
  assert.equal(await confirmation.evaluate(el => el.scrollWidth <= el.clientWidth), true);
  await snap("delete-phone");
  await confirmation.getByText("Cancel").click();
  await click("Back to inbox");
  await page.setViewportSize({ width: 1150, height: 850 });
  await click("#all-messages");
  await page.getByRole("button", { name: "#all-messages", exact: true, pressed: true }).waitFor();
  assert.equal(await find("Needs input").getAttribute("aria-pressed"), "false");
  await page.locator(".ib-list button").first().click();
  await page.waitForTimeout(500);
  await snap("desktop");
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  console.log("Phone and desktop layout, No, attachment validation and upload retry passed");

  await page.close();
}

// Exercise the packaged main window against the same disposable daemon
// as the paired phone. Only the Tauri IPC transport and board source are stubbed.
async function checkInboxSettings(page, columns) {
  const settings = page.locator(".ib-settings");
  await settings.getByRole("button", { name: "Save chat" }).waitFor();
  // A fresh directory response can replace the cached panel.
  await page.locator('#refresh[aria-busy="false"]').waitFor();
  const layout = await settings.evaluate(grid => {
    const root = grid.closest("#inbox");
    return {
      available: root.clientWidth,
      gutter: root.offsetWidth - root.clientWidth,
      used: grid.offsetWidth,
      columns: grid.firstElementChild.offsetTop === grid.lastElementChild.offsetTop ? 2 : 1,
      overflow: root.scrollWidth > root.clientWidth,
    };
  });
  assert.equal(layout.used, Math.min(1100 - layout.gutter, layout.available - 32), JSON.stringify(layout));
  assert.equal(layout.columns, columns);
  assert.equal(layout.overflow, false);
}

async function resizePanels(page) {
  const left = page.getByRole("separator", { name: "Sidebar width" });
  const right = page.getByRole("separator", { name: "Right panel width" });
  const width = async (selector) => page.locator(selector).evaluate((node) => node.offsetWidth);
  const start = async (divider, dx) => {
    const box = await divider.boundingBox();
    const x = box.x + box.width / 2, y = box.y + box.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + dx, y, { steps: 6 });
  };
  const side = await width("#sidebar"), dock = await width("#dock");
  await start(left, 68);
  assert.equal(await width("#sidebar"), side + 68);
  assert.equal(await page.evaluate(() => sessionStorage.getItem("widths")), null);
  await page.mouse.up();
  await start(right, -124);
  await page.mouse.up();
  assert.equal(await right.evaluate((node) => node.matches(":focus")), false);
  assert.equal(await right.evaluate((node) => getComputedStyle(node, "::after").backgroundColor), "rgba(0, 0, 0, 0)");
  assert.equal(await width("#dock"), dock + 124);
  await page.evaluate(() => window.gentCenter.preferences({
    appearance: "system", stack: false, pins: [], widths: { sidebar: 210, dock: 320 },
  }));
  assert.equal(await width("#sidebar"), side + 68);
  assert.equal(await width("#dock"), dock + 124);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({ path: path.join(process.env.INBOX_SCREENSHOTS, "resized.png") });
  await start(left, -44);
  await page.keyboard.press("Escape");
  await page.mouse.up();
  assert.equal(await width("#sidebar"), side + 68);
  await right.press("Shift+ArrowRight");
  await reloadDesktop(page);
  assert.equal(await width("#sidebar"), side + 68);
  assert.equal(await width("#dock"), dock + 123);
  await start(right, -150);
  await page.evaluate(() => window.gentCenter.paintDock());
  assert.equal(await page.locator("body.resizing").count(), 1);
  await page.keyboard.press("Escape");
  await page.mouse.up();
  assert.equal(await width("#dock"), dock + 123);
  await page.locator("#tab-dashboard").click();
  const checkGallery = async () => {
    assert.equal(await page.locator("#sidebar:visible, #dock:visible, .panel-divider:visible").count(), 0);
    for (const name of ["Toggle sidebar", "Control Center", "Inbox settings"])
      assert.equal(await page.getByRole("button", { name, exact: true }).isVisible(), false);
    assert.equal(await width("#work"), page.viewportSize().width - await width("#rail"));
    assert.equal(await page.locator("#tab-inbox .badge").isVisible(), true);
  };
  await checkGallery();
  await page.setViewportSize({ width: 600, height: 800 });
  await page.keyboard.press("Control+Shift+i");
  await checkGallery();
  // A delayed message load or an Inbox refresh must not reopen the panel.
  await page.evaluate(() => {
    window.gentCenter.layout();
    window.gentCenter.paintDock();
  });
  await page.setViewportSize({ width: 1440, height: 916 });
  await checkGallery();
  await page.locator("#tab-inbox").click();
  assert.equal(await width("#sidebar"), side + 68);
  assert.equal(await width("#dock"), dock + 123);
  await page.setViewportSize({ width: 1130, height: 800 });
  await page.waitForFunction(() => document.querySelector("#work").offsetWidth >= 460);
  await page.setViewportSize({ width: 990, height: 800 });
  await right.waitFor({ state: "hidden" });
  await left.waitFor();
  await page.setViewportSize({ width: 600, height: 800 });
  await left.waitFor({ state: "hidden" });
  await page.setViewportSize({ width: 1440, height: 916 });
  await right.waitFor();
  assert.equal(await width("#dock"), dock + 123);
  await page.evaluate(() => window.gent.setDashboardFullscreen(true));
  assert.equal(await page.locator(".panel-divider:visible").count(), 0);
  await page.evaluate(() => window.gent.setDashboardFullscreen(false));
  await page.locator("#tab-inbox").click();
  await left.dblclick();
  assert.equal(await width("#sidebar"), side);
  assert.equal(await width("#dock"), dock + 123);
  await right.press("Enter");
  assert.equal(await width("#dock"), dock);
  await left.press("End");
  await right.press("End");
  assert.equal(await width("#work"), 460);
  assert.equal(await page.locator("#side-list").getByText("Inbox settings").count(), 0);
  await inboxCog(page).press("Enter");
  await checkInboxSettings(page, 1);
  assert.equal(await inboxCog(page).isVisible(), false);
  assert.equal(await page.locator("#activity-search").isVisible(), false);
  await left.press("Home");
  await right.press("Home");
  assert.equal(await width("#sidebar"), 176);
  assert.equal(await width("#dock"), 268);
  for (const id of ["#dock", "#sidebar"])
    assert.equal(await page.locator(id).evaluate((node) => node.scrollWidth <= node.clientWidth), true, id);
  await left.press("Enter");
  await right.press("Enter");
  await checkInboxSettings(page, 2);
  await page.setViewportSize({ width: 1920, height: 1080 });
  await checkInboxSettings(page, 2);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({ path: path.join(process.env.INBOX_SCREENSHOTS, "inbox-settings.png") });
  await page.setViewportSize({ width: 1440, height: 916 });
  await page.getByRole("button", { name: "Back to inbox" }).click();
  await page.locator(".feed .post").first().waitFor();
  console.log("Panel drag, cancel, keyboard, restore, responsive Inbox settings, full-width Dashboards, fullscreen and reset passed");
}

async function dashboardViews(page) {
  const tab = page.locator("#tab-dashboard");
  const input = page.locator("#board-query");
  const titles = () => page.locator("#dashboard .board-card h2").allTextContents();
  const publish = (revision) => page.evaluate(revision => {
    const rows = ["East","West","South"].map((name, i) => ({
      agent: "station-" + i, revision, chat: name + " team", updated_at: 1788600000,
      board: { title: name + " coast", html: "<p>Live feed</p>" },
    }));
    // A pending directory read can complete after a synthetic publication.
    // The simulated supervisor must then return the current boards as well.
    window.fixtureBoards = rows;
    window.gentDashboards.receive({ rows });
  }, revision);
  await publish(1);
  await publish(2);
  await publish(3);
  assert.equal(await tab.locator(".badge").count(), 0);
  const dot = await tab.evaluate(el => {
    const {width, backgroundColor} = getComputedStyle(el, "::after");
    return {width, backgroundColor};
  });
  assert.equal(dot.width, "9px");
  assert.equal(dot.backgroundColor, "rgb(94, 163, 239)");
  assert.equal(await page.locator("#tab-inbox .badge").isVisible(), true);
  await tab.click();
  assert.equal(await tab.getAttribute("aria-description"), null);
  await page.locator("#grid-add").click();
  await page.locator("#grid-name").fill("Coasts");
  await page.locator("#grid-save").click();
  assert.deepEqual(await titles(), []);
  await publish(4);
  for (const name of ["West", "East"]) {
    await input.fill(name);
    await input.press("ArrowDown");
    await input.press("Enter");
  }
  await input.press("Escape");
  assert.deepEqual(await titles(), ["West coast", "East coast"]);
  await page.locator(".board-move").first().press("End");
  assert.deepEqual(await titles(), ["East coast", "West coast"]);
  await page.locator("#display-choice").selectOption("1");
  await page.getByRole("button", {name: "Open dashboard in fullscreen", exact:true}).first().click();
  assert.deepEqual(await page.evaluate(() => window.lastOpened), ["station-0", false, true, 1]);
  await page.getByRole("button", {name: "Fullscreen grid", exact:true}).click();
  const grid = await page.evaluate(() => JSON.parse(sessionStorage.getItem("grids"))[0]);
  assert.deepEqual(await page.evaluate(() => window.lastOpened), [grid.id, true, true, 1]);
  assert.deepEqual(grid.agents, ["station-0","station-1"]);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({ path: path.join(process.env.INBOX_SCREENSHOTS, "views.png") });
  await page.evaluate(() => window.gent.setDashboardFullscreen(true));
  await page.locator("#dashboard-grid-size").selectOption("3x0");
  await page.locator(".board-grid-span").first().selectOption("2");
  await page.evaluate(() => window.gent.setDashboardFullscreen(false));
  const saved = await page.evaluate(() => JSON.parse(sessionStorage.getItem("grids"))[0]);
  assert.deepEqual(saved.size, { columns: 3, rows: 0 });
  assert.deepEqual(saved.spans, { "station-0": 2 });
  await page.locator("#grid-tabs button").first().click();
  assert.deepEqual(await titles(), ["East coast", "West coast", "South coast"]);
  await input.fill("South team");
  assert.deepEqual(await titles(), ["South coast"]);
  await page.locator("#grid-add").click();
  await page.locator("#grid-name").fill("South");
  await page.locator("#grid-save").click();
  assert.deepEqual(await titles(), ["South coast"]);
  await page.locator("#grid-edit").click();
  await page.locator("#grid-name").fill("South only");
  await page.locator("#grid-save").click();
  assert.deepEqual(await page.locator("#grid-tabs button span").allTextContents(), ["All", "Coasts", "South only"]);
  await page.locator("#grid-tabs").getByText("Coasts").click();
  await publish(5);
  assert.deepEqual(await titles(), ["East coast", "West coast"]);
  const other = page.locator("#grid-tabs").getByText("South only");
  await other.click({button:"right"});
  await publish(6);
  assert.equal(await page.getByRole("menuitem", {name:"Delete grid…"}).count(), 1);
  await page.getByRole("menuitem", {name:"Delete grid…"}).click();
  assert.equal(await page.evaluate(() => document.activeElement.innerText), "Cancel");
  await page.keyboard.press("Escape");
  await other.click({button:"right"});
  await page.getByRole("menuitem", {name:"Delete grid…"}).click();
  const dialog = page.getByRole("dialog", {name:"Delete “South only”?"});
  await dialog.getByRole("button", {name:"Delete grid"}).click();
  assert.deepEqual(await page.locator("#grid-tabs button span").allTextContents(), ["All", "Coasts"]);
  assert.deepEqual(await titles(), ["East coast", "West coast"]);
  assert.equal(await page.getByRole("button", {name:"Remove from grid"}).count(), 2);
  await page.locator(".board-toggle").filter({ hasText:"East coast" }).first().click({button:"right"});
  await page.getByRole("menuitem", {name:"Remove from grid"}).click();
  assert.deepEqual(await titles(), ["West coast"]);
  await reloadDesktop(page);
  await tab.click();
  await page.locator("#grid-tabs").getByText("Coasts").click();
  await publish(6);
  assert.deepEqual(await titles(), ["West coast"]);
  await page.locator("#grid-edit").click();
  await page.locator("#grid-delete").click();
  await page.locator("#grid-delete").click();
  assert.deepEqual(await titles(), ["East coast", "West coast", "South coast"]);
  await reloadDesktop(page);
  console.log("Dashboard dot, static grids, search, order, display selection, restore and removal passed");
}

async function reloadDesktop(page) {
  await page.reload();
  await page.locator(".feed .post").first().waitFor();
  await page.evaluate(() => document.fonts.load("500 12px Inter").then(() => document.fonts.ready));
}

async function macNotifications(page) {
  const card = page.locator("section.card").filter({has:page.getByText("macOS notifications",{exact:true})});
  assert.equal(await card.isVisible(),false);
  await page.evaluate(() => {
    window.permissionActions = [];
    window.permissionState = {authorization:"not_determined"};
    window.gent.notificationAccess = async action => {
      window.permissionActions.push(action);
      if (action === "open") return;
      if (action === "request") window.permissionState = {authorization:"authorized",alerts:true,badges:false};
      dispatchEvent(new CustomEvent("gent-message", {
        detail:{page:"notification_access",...window.permissionState},
      }));
    };
    window.gentMacNotifications.load();
  });
  const request = card.getByRole("button",{name:"Request permission"});
  await request.click();
  await card.getByText(/Banners on.*Dock badge off/).waitFor();
  await card.getByText(/Badge application icon/).waitFor();
  await card.getByText("Open Notification Settings…").click();
  await page.evaluate(() => {
    window.permissionState.badges = true;
    dispatchEvent(new Event("focus"));
  });
  await card.getByText(/Banners on.*Dock badge on/).waitFor();
  await card.getByText(/Waiting for the Inbox count/).waitFor();
  for (const [count, applied, hint] of [
    [1, false, /didn’t confirm the Dock label/],
    [1, true, /set the Dock label to 1\./],
    [105, true, /set the Dock label to 99\+/],
    [0, true, /Dock badge is clear/],
  ]) {
    await page.evaluate(([inbox_count,tile_applied]) => {
      Object.assign(window.permissionState, {inbox_count,tile_applied});
    }, [count, applied]);
    await card.getByRole("button", {name:"Check again",exact:true}).click();
    await card.getByText(new RegExp("Inbox count " + count + "$")).waitFor();
    await card.getByText(hint).waitFor();
  }
  await page.evaluate(() => { window.permissionState.authorization="denied"; });
  await card.getByRole("button", {name:"Check again",exact:true}).click();
  assert.equal(await request.isVisible(),false);
  await card.getByText(/Allow Notifications and Badge application icon/).waitFor();
  assert.deepEqual(await page.evaluate(() => window.permissionActions),["check","request","open",...Array(6).fill("check")]);
  console.log("macOS permission request, existing alerts, badge settings, denial and focus refresh passed");
}

async function startup(page) {
  await page.locator("#tab-settings").click();
  const boot = page.locator("#pref-boot"), login = page.locator("#pref-login");
  await login.waitFor();
  const original = page.viewportSize();
  for (const width of [460, 1440]) {
    await page.setViewportSize({ width, height: 780 });
    const aligned = await page.evaluate(() => {
      const bounds = selector => document.querySelector(selector).getBoundingClientRect();
      const card = bounds("#settings .card");
      const label = bounds('label[for="appearance"]');
      const select = bounds("#appearance");
      return label.left === bounds("#preferences h2").left &&
        label.left - card.left >= 12 && card.right - select.right === label.left - card.left;
    });
    assert.ok(aligned, "Appearance must match Settings card padding at " + width);
  }
  await page.setViewportSize(original);
  assert.equal(await boot.isVisible(), false);
  await page.evaluate(() => {
    const send = window.gent.send;
    const values = {boot:true, login:false};
    window.gentSettings.receive({values, boot_error:"Boot job missing"});
    window.gent.send = async (request) => {
      if (request.op !== "set") return send(request);
      (window.changes ??= []).push(request);
      values[request.key] = request.enabled;
      window.gentSettings.receive({values});
    };
  });
  const retry = page.getByRole("button",{name:"Retry boot setup"});
  await page.getByText("Boot job missing").waitFor();
  assert.equal(await boot.evaluate(b => b.indeterminate), true);
  await retry.click();
  assert.equal(await retry.isVisible(), false);
  assert.equal(await boot.evaluate(b => b.indeterminate), false);
  assert.ok(await boot.isChecked());
  await boot.uncheck();
  await boot.check();
  assert.equal(await login.isChecked(), false);
  assert.deepEqual(await page.evaluate(() => window.changes),
    [true,false,true].map(enabled => ({op:"set",key:"boot",enabled})));
  console.log("Separate macOS daemon boot and graphical login settings passed");
}

async function dashboardAppearance() {
  const ui = path.resolve("crates/gent-link/src/desktop/tauri/ui");
  for (const shell of ["tray", "grid", "popout"]) {
    const page = await browser.newPage({colorScheme:"dark"});
    page.setDefaultTimeout(3500);
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await page.addInitScript(() => { window.gent = {ready: async () => {}, send: async () => {}}; });
    await page.goto("file://" + path.join(ui, shell + ".html"));
    const change = appearance => page.evaluate(appearance => {
      dispatchEvent(new CustomEvent("gent-message", {detail:{appearance}}));
    }, appearance);
    const palette = async dark => {
      await page.waitForFunction(t => document.documentElement.dataset.theme === t, dark ? "dark" : "light");
      assert.equal(await page.locator("html").evaluate(el => getComputedStyle(el).backgroundColor),
        dark ? "rgb(34, 37, 43)" : "rgb(255, 255, 255)");
      if (shell === "tray") assert.equal(await page.locator(".brand img").getAttribute("src"),
        dark ? "inkling-night.svg" : "inkling.svg");
    };
    await palette(true);
    await change("light");
    await palette(false);
    await page.emulateMedia({colorScheme:"light"});
    await change("dark");
    await palette(true);
    await change("system");
    await palette(false);
    await page.emulateMedia({colorScheme:"dark"});
    await palette(true);
    assert.deepEqual(errors, []);
    await page.close();
  }
  console.log("Tray, grid and dashboard popout follow Desktop and system appearance");
}

async function desktopUpdates(page) {
  const check = page.getByRole("button", { name: "Check for updates", exact: true });
  const install = page.getByRole("button", { name: "Install update", exact: true });
  const notice = page.locator("#about-notice");
  const offer = { channel: "beta", commit: "a".repeat(40) };
  const reply = (data) => page.evaluate(detail => {
    dispatchEvent(new CustomEvent("gent-message", {detail}));
  }, data);
  const result = (data) => reply({ page: "desktop_update", ...data });
  const available = () => result({ offer, notice: "Update available · beta aaaaaaaaaaaa" });
  await page.locator("#tab-about").click();
  assert.equal(await install.isVisible(), false);
  await check.click();
  assert.equal(await page.locator("#check-update").isDisabled(), true);
  await available();
  await page.locator("#tab-dashboard").click();
  await page.locator("#tab-about").click();
  await install.click();
  assert.equal(await install.isVisible(), false);
  assert.equal(await page.locator("#check-update").isDisabled(), true);
  assert.deepEqual(await page.evaluate(() => window.updateRequests), [
    { op: "check_update" }, { op: "install_update", ...offer },
  ]);
  await reply({ update_progress: "Update · Building aaaaaaa" });
  assert.match(await page.locator("#update-progress").innerText(), /Building/);
  await result({ notice: "Installed aaaaaaaaaaaa. Quit and reopen Gent Desktop." });
  await reply({ update_progress: null });
  assert.match(await notice.innerText(), /Quit and reopen/);
  assert.equal(await install.isVisible(), false);
  await check.click();
  await available();
  await install.click();
  await result({ error: "The release or channel changed. Check for updates again." });
  assert.match(await notice.innerText(), /changed/);
  assert.equal(await install.isVisible(), false);
  await check.click();
  await available();
  await reply({ update_progress: "Update · Verifying" });
  assert.equal(await install.isVisible(), false);
  await reply({ update_progress: null });
  await check.click();
  await result({ notice: "You’re running the current beta release." });
  assert.equal(await install.isVisible(), false);
  assert.equal(await check.isEnabled(), true);
  await page.locator("#tab-inbox").click();
  console.log("About update offer, exact install request, progress, stale release and retry passed");
}

// Derive hit points from layout, then exercise the real pointer and keyboard.
// Programmatic selection alone succeeds even when the UI intercepts a drag.
async function dragCopy(page, node, fragment, duringDrag) {
  await page.locator('#refresh[aria-busy="false"]').waitFor();
  await node.scrollIntoViewIfNeeded();
  const [first, last, expected] = await node.evaluate((el, fragment) => {
    const value = el.textContent;
    const start = fragment ? value.indexOf(fragment) : 0;
    if (start < 0) throw Error("Missing selection target");
    const end = start + (fragment || value.slice(0, 5)).length;
    function point(at, right) {
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      while (walker.nextNode()) {
        const text = walker.currentNode;
        if (at < text.length) {
          const range = document.createRange();
          range.setStart(text, at);
          range.setEnd(text, at + 1);
          const rect = range.getBoundingClientRect();
          return [right ? rect.right - 0.75 : rect.left + 0.75, rect.top + rect.height / 2];
        }
        at -= text.length;
      }
      throw Error("Missing selection endpoint");
    }
    return [point(start, false), point(end - 1, true), value.slice(start, end)];
  }, fragment);
  const destination = () => page.evaluate(() => document.querySelector(".compose-bar textarea")?.placeholder);
  const before = await destination();
  await page.mouse.move(...first);
  await page.mouse.down();
  if (duringDrag) await duringDrag();
  await page.mouse.move(...last, {steps:12});
  await page.mouse.up();
  assert.equal(await page.evaluate(() => getSelection().toString()), expected);
  await page.keyboard.press("Control+c");
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), expected);
  assert.equal(await destination(), before);
  return [first[0] + 6, first[1]];
}

async function desktopMenus(page) {
  const menu = page.getByRole("menu");
  const items = menu.getByRole("menuitem");
  const mention = page.locator(".feed .ib-inline");
  const idle = () => page.locator('#refresh[aria-busy="false"]').waitFor();
  const dismiss = async () => {
    await page.keyboard.press("Escape");
    await menu.waitFor({state:"detached"});
  };
  await idle();
  await page.evaluate(() => {
    window.gent.editMenu = async mode => { window.editMode = mode; };
    window.addEventListener("contextmenu", e => { window.suppressed = e.defaultPrevented; });
  });
  for (const selector of ["#tab-dashboard", ".brand img", "#refresh"]) {
    await page.locator(selector).click({button:"right"});
    assert.equal(await page.evaluate(() => window.suppressed && !window.editMode), true);
    assert.equal(await menu.count(), 0);
  }
  await page.locator("#activity-search").click({button:"right"});
  assert.deepEqual(await page.evaluate(() => [window.suppressed, window.editMode]), [true, "edit"]);
  await mention.click({button:"right"});
  assert.deepEqual(await items.allTextContents(), ["Show messages", "Edit tag…", "Delete tag…"]);
  await page.keyboard.press("End");
  assert.equal(await items.last().evaluate(el => el === document.activeElement), true);
  await dismiss();
  assert.equal(await mention.evaluate(el => el === document.activeElement), true);
  await mention.press("Shift+F10");
  await menu.getByText("Edit tag…").click();
  await idle();
  assert.equal(await page.getByLabel("Shared tag", {exact:true}).inputValue(), "incidents");
  const row = page.locator(".ib-tag-row").filter({hasText:"#incidents"});
  await row.locator(".ib-token").click({button:"right"});
  await items.first().click();
  await idle();
  assert.deepEqual(await page.locator(".feed .post-text").allTextContents(), ["Service restored."]);
  // A selected shared tag and an unselected chat tag keep their own
  // hashtag colors when the system theme changes.
  for (const [scheme, incident, builder] of [
    ["light", "rgb(164, 65, 19)", "rgb(3, 107, 123)"],
    ["dark", "rgb(255, 153, 97)", "rgb(104, 211, 226)"],
  ]) {
    await page.emulateMedia({colorScheme:scheme});
    await page.waitForFunction(value => document.documentElement.dataset.theme === value, scheme);
    for (const [name, color] of [["incidents", incident], ["builder", builder]]) {
      const row = page.locator("#side-list .side-option").filter({hasText:name});
      const colors = await row.evaluate(b => [
        getComputedStyle(b.querySelector("svg line")).stroke,
        getComputedStyle(b.querySelector("span:not(.badge)")).color,
      ]);
      assert.deepEqual(colors, [color, color], name + " in " + scheme);
    }
  }
  await page.locator("#side-list .side-option").filter({hasText:"incidents"}).click({button:"right"});
  assert.deepEqual(await items.allTextContents(), ["Show messages", "Edit tag…", "Delete tag…"]);
  await page.locator("#breadcrumb").click();
  assert.equal(await menu.count(), 0);
  await page.locator("#side-list .side-option").filter({hasText:"all-messages"}).click();
  await idle();
  const message = page.locator(".feed .post-text").filter({hasText:"First build finished."});
  await message.click({button:"right"});
  assert.deepEqual((await items.allTextContents()).filter(label => !/^Mark as (un)?read$/.test(label)),
    ["Reply", "Edit message tags…", "Acknowledge 👍", "Copy as Markdown", "Copy message ID", "Delete message…"]);
  await menu.getByText("Acknowledge 👍").click();
  const post = page.locator(".feed .post").filter({has:page.getByText(/First build finished/)});
  await post.locator('.reactions[aria-busy=false] [data-emoji="👍"][aria-pressed=true]').waitFor();
  await page.evaluate(() => window.gentInbox.load());
  await message.click({button:"right"});
  await menu.getByText("Remove reaction 👍").click();
  await post.locator('.reactions[aria-busy=false] [data-emoji="👍"][aria-pressed=false]').waitFor();
  await message.click({button:"right"});
  await menu.getByText("Delete message…").click();
  const confirmation = page.getByRole("dialog", {name:"Delete message?"});
  await confirmation.waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.innerText), "Cancel");
  await page.keyboard.press("Enter");
  await confirmation.waitFor({ state:"hidden" });
  await message.waitFor();
  await page.context().grantPermissions(["clipboard-read","clipboard-write"]);
  await message.press("Shift+F10");
  await menu.getByText("Copy as Markdown").click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()),await message.textContent());
  await message.click({button:"right"});
  await menu.getByText("Copy message ID").click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()),
    await message.evaluate(el => el.closest("article").dataset.id));
  const plain = page.locator(".feed .post-text").filter({hasText:"Service restored."});
  await dragCopy(page, plain, "restored");
  const selected = await dragCopy(page, message, "See #incidents and");
  await page.evaluate(async () => {
    const result = await window.fixtureInbox({action:{kind:"tag",name:"refresh-test",settings:{}}});
    if (result.error) throw Error(result.error);
    await window.gentInbox.load();
  });
  assert.equal(await page.evaluate(() => getSelection().toString()), "See #incidents and");
  await page.mouse.click(...selected, {button:"right"});
  assert.equal(await menu.count(), 0);
  assert.equal(await page.evaluate(() => window.editMode), "selection");
  await page.evaluate(() => {
    getSelection().removeAllRanges();
    delete window.gent.editMenu;
  });
  console.log("Desktop menus, tag editor and filtering, selection, keyboard and dismissal passed");
}

async function inboxNavigation(page) {
  const button = (name) => page.locator("#inbox").getByRole("button", {name, exact:true});
  const side = (name) => page.locator("#side-list").getByRole("button", {name, exact:true});
  const idle = () => page.locator('#refresh[aria-busy="false"]').waitFor();
  const messages = page.locator(".feed .post-text");
  const mention = messages.locator(".ib-inline");
  const draft = page.locator(".compose-bar textarea");
  const back = page.locator("#go-back"), forward = page.locator("#go-forward");
  await idle();
  assert.deepEqual(await mention.allTextContents(), ["#incidents"]);
  const first = messages.filter({hasText:"First build finished."});
  await first.click();
  assert.equal(await draft.count(), 0, "clicking text must not redirect the composer");
  await first.click({button:"right"});
  await page.getByRole("menuitem",{name:"Reply",exact:true}).click();
  await draft.fill("Unsent navigation draft");
  const link = await mention.elementHandle();
  await page.evaluate(() => window.gentInbox.load());
  await messages.filter({hasText:"Tell me more"}).waitFor();
  assert.equal(await link.evaluate(node => node.isConnected),true);
  await mention.scrollIntoViewIfNeeded();
  const scroll = await page.locator(".feed").evaluate(node => node.scrollTop);
  // Freeze one activity response. Even a first visit can use exact matches
  // in the unfiltered page before the daemon returns a complete result.
  await page.evaluate(() => {
    const send = window.gent.send;
    window.gent.send = async (m) => {
      if (m.request?.action?.tag === "incidents" && !window.releaseFilter) {
        await new Promise(resolve => { window.releaseFilter = resolve; });
      }
      return send(m);
    };
  });
  await mention.click();
  await page.waitForFunction(() => !!window.releaseFilter);
  assert.deepEqual(await messages.allTextContents(), ["Service restored."]);
  assert.equal(await page.locator("#breadcrumb strong").innerText(), "incidents");
  assert.match(await page.locator("#checking").textContent(), /Checking/);
  await back.click();
  await idle();
  await page.evaluate(() => window.releaseFilter());
  assert.equal(await draft.inputValue(), "Unsent navigation draft");
  assert.equal(await page.locator(".feed").evaluate(node => node.scrollTop), scroll);
  await forward.click();
  await idle();
  assert.deepEqual(await messages.allTextContents(), ["Service restored."]);
  await page.locator("#tab-dashboard").click();
  await page.keyboard.press("Alt+ArrowLeft");
  await idle();
  assert.deepEqual(await messages.allTextContents(), ["Service restored."]);
  await page.keyboard.press("Alt+ArrowRight");
  assert.equal(await page.locator("#dashboard").isVisible(), true);
  await back.click();
  await side("#all-messages").click();
  assert.equal(await forward.isDisabled(), true);
  await idle();

  // Keep settings and directory requests pending on the second visit.
  await side("Tags").click();
  await idle();
  await page.getByLabel("New shared tag",{exact:true}).fill("Release Notes");
  await button("orange").click();
  await button("Create tag").click();
  await page.getByText("#release-notes saved.",{exact:true}).waitFor();
  await button("Done editing tags").click();
  const chats = page.getByRole("combobox",{name:"Connected chats"});
  await chats.fill("QA");
  await chats.press("Enter");
  await button("#qa").waitFor();
  await page.getByLabel("Chat tag",{exact:true}).fill("quality");
  await button("violet").click();
  const shared = page.getByRole("combobox",{name:"Shared tags"});
  await shared.fill("release");
  await shared.press("Enter");
  await button("#release-notes").waitFor();
  await button("Save chat").click();
  await button("#quality").waitFor();
  await button("Back to inbox").click();
  await idle();
  await page.evaluate(() => {
    const send = window.gent.send;
    window.gent.send = async (m) => {
      if (m.request === "directory" && !window.releaseDirectory) {
        await new Promise(resolve => { window.releaseDirectory = resolve; });
      }
      return send(m);
    };
  });
  await inboxCog(page).click();
  await page.waitForFunction(() => !!window.releaseDirectory);
  await button("#quality").click({button:"right"});
  assert.deepEqual(await page.getByRole("menuitem").allTextContents(), ["Show messages","Chat settings…","Delete chat tag…"]);
  await page.getByRole("menuitem", {name:"Chat settings…"}).click();
  assert.equal(await button("#release-notes").isVisible(),true);
  const prompt = page.getByLabel("Instructions for this chat");
  await prompt.fill("Keep this during a refresh");
  await page.evaluate(() => window.releaseDirectory());
  await idle();
  assert.equal(await prompt.inputValue(),"Keep this during a refresh");
  await button("#release-notes").click({button:"right"});
  await page.getByRole("menuitem", {name:"Remove from chat"}).click();
  assert.equal(await button("#release-notes").count(), 0);
  await button("Delete chat tag…").click();
  await page.getByRole("dialog", {name:"Delete #quality?"}).waitFor();
  await page.keyboard.press("Escape");
  assert.equal(await prompt.inputValue(), "Keep this during a refresh");
  await button("Remove #quality").click({button:"right"});
  assert.equal(await page.getByRole("menu").count(), 0);
  assert.equal(await prompt.inputValue(), "Keep this during a refresh");
  await button("Remove #quality").click();
  await button("#quality").waitFor({state:"detached"});
  await button("Back to inbox").click();
  await idle();
  console.log("Tag picker, inline links, Back and Forward, cached views and out-of-order refresh passed");
}

async function deleteTags(page) {
  const side = (name) => page.locator("#side-list .side-option").filter({hasText:name});
  const menu = page.getByRole("menuitem");
  const dialog = page.getByRole("dialog");
  const idle = () => page.locator('#refresh[aria-busy="false"]').waitFor();
  await page.setViewportSize({ width: 1440, height: 916 });
  await page.locator("#tab-inbox").click();
  await side("all-messages").click();
  await idle();
  assert.equal(await side("general").count(), 0);
  assert.equal(await side("all-messages").count(), 1);
  await side("incidents").click();
  await idle();
  await page.locator(".feed .post-text").filter({hasText:"Service restored."}).click({button:"right"});
  await menu.getByText("Edit message tags…").click();
  const chip = page.locator(".reply-form .ib-token").filter({hasText:"#incidents"});
  await chip.click({button:"right"});
  await menu.getByText("Remove from message").click();
  assert.equal(await chip.count(), 0);
  await page.locator(".reply-form").getByText("Cancel", {exact:true}).click();
  await idle();
  assert.equal(await page.locator(".feed .post-text").count(), 1);
  await side("incidents").click({button:"right"});
  await menu.getByText("Delete tag…").click();
  await dialog.getByText("Delete #incidents?").waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.innerText), "Cancel");
  await page.keyboard.press("Enter");
  await dialog.waitFor({state:"hidden"});
  assert.equal(await side("incidents").count(),1);
  await side("incidents").press("Shift+F10");
  await menu.getByText("Delete tag…").click();
  await dialog.getByText("Delete tag", {exact:true}).click();
  await side("incidents").waitFor({state:"detached"});
  await idle();
  assert.equal(await side("all-messages").getAttribute("aria-current"), "true");
  await page.locator(".feed .post-text").filter({hasText:"Service restored."}).waitFor();
  assert.equal(await page.locator(".feed .ib-inline").count(), 0);
  await side("builder").click();
  await idle();
  await side("builder").click({button:"right"});
  // Overview counts and incoming posts rebuild the sidebar during a click.
  await page.evaluate(() => window.gentCenter.drawSide());
  assert.equal(await menu.getByText("Delete chat tag…").count(), 1);
  await menu.getByText("Delete chat tag…").click();
  await dialog.getByText("Delete #builder?").waitFor();
  assert.match(await dialog.innerText(), /Builder/);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({ path: path.join(process.env.INBOX_SCREENSHOTS, "delete-desktop.png") });
  await dialog.getByText("Delete chat tag", {exact:true}).dblclick();
  await side("builder").waitFor({state:"detached"});
  await idle();
  await page.locator("#refresh").click();
  await idle();
  assert.equal(await side("builder").count(), 0);
  assert.equal(await page.locator(".feed .ib-token").filter({hasText:"#builder"}).count(), 0);
  await page.locator(".feed .post-text").filter({hasText:"Service restored."}).waitFor();
  await inboxCog(page).click();
  await idle();
  const chat = page.getByRole("combobox",{name:"Connected chats"});
  await chat.fill("Builder");
  await chat.press("Enter");
  await side("builder").waitFor();
  await side("Tags").click();
  await idle();
  const draft = page.getByLabel("New shared tag", {exact:true});
  await draft.fill("draft");
  await page.locator(".ib-tag-row").filter({hasText:"#release-notes"}).click({button:"right"});
  await menu.getByText("Delete tag…").click();
  await dialog.getByText("Delete tag", {exact:true}).click();
  await side("release-notes").waitFor({state:"detached"});
  assert.equal(await draft.inputValue(), "draft");
  console.log("Chat and shared tag deletion, safe default, single #all-messages view, history and reconnect passed");
}

async function roomMessages(page) {
  const side = (name) => page.locator("#side-list .side-option").filter({hasText:name});
  const draft = page.locator(".compose-bar textarea");
  const idle = () => page.locator('#refresh[aria-busy="false"]').waitFor();
  const open = async name => {
    await side(name).click();
    await idle();
  };
  await page.setViewportSize({width:1280, height:820});
  await page.emulateMedia({colorScheme:"dark"});
  await page.evaluate(async () => {
    const save = async (kind, data) => {
      const result = await window.fixtureInbox({action:{kind,...data}});
      if (result.error) throw Error(result.error);
    };
    const {result:chats} = await window.fixtureInbox("directory");
    window.assign = (name) => save("chat", {
      chat: chats.find(c => c.name === name).id,
      enrollment:{chat_tag:{name:name.toLowerCase(),color:"blue"},tags:["builds"]},
    });
    await save("tag",{name:"builds",settings:{}});
    await window.assign("Builder");
    await window.gentInbox.desktop.home();
  });
  await idle();
  await page.evaluate(() => window.gentInbox.desktop.channel({tag:"general"}));
  await idle();
  assert.equal(await side("all-messages").getAttribute("aria-current"), "true");
  assert.equal(await page.locator(".room-caption").count(),0);
  await open("all-messages");
  assert.equal(await page.locator(".room-caption").count(),0);
  await open("builds");
  assert.equal(await draft.getAttribute("placeholder"), "Message #builds · 1 chat…");
  await draft.fill("Room check");
  await page.evaluate(async () => {
    await window.assign("QA");
    await window.gentInbox.load();
  });
  assert.equal(await draft.inputValue(), "Room check");
  assert.equal(await page.locator(".send").isDisabled(), true);
  await page.getByRole("button",{name:"Use these recipients"}).click();
  const caption = page.locator(".room-caption summary");
  assert.match(await caption.innerText(), /2 chats/);
  for (const tag of ["#builder","#qa"]) assert.ok((await caption.textContent()).includes(tag));
  await open("qa");
  assert.equal(await draft.getAttribute("placeholder"), "Message #qa…");
  assert.equal(await draft.inputValue(), "");
  await page.setViewportSize({width:460, height:560});
  await page.locator("#sidebar").waitFor({state:"hidden"});
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  const search = page.locator("#activity-search");
  await search.fill("no-such-message");
  await page.getByRole("button", {name:"Clear search", exact:true}).click();
  await idle();
  assert.equal(await search.inputValue(), "");
  assert.equal(await draft.getAttribute("placeholder"), "Message #qa…");
  await page.getByRole("button", {name:"Toggle sidebar"}).click();
  await page.locator("#sidebar").waitFor();
  // Opening settings during the search debounce must cancel the pending navigation.
  await inboxCog(page).evaluate(cog => {
    const search = document.querySelector("#activity-search");
    search.value = "unfinished";
    search.dispatchEvent(new Event("input"));
    cog.click();
  });
  await idle();
  await page.locator("#sidebar").waitFor({state:"hidden"});
  assert.equal(await search.inputValue(), "");
  assert.equal(await page.getByLabel("Chat tag", {exact:true}).inputValue(), "qa");
  await page.locator("#go-back").click();
  await idle();
  assert.equal(await draft.getAttribute("placeholder"), "Message #qa…");
  await page.setViewportSize({width:1280, height:820});
  await page.locator("#sidebar").waitFor();
  await search.fill("other-filter");
  await page.getByRole("button", {name:"Clear search", exact:true}).waitFor();
  await draft.fill("Private QA check");
  await draft.press("Enter");
  assert.equal(await search.inputValue(), "other-filter");
  await page.locator(".post:not(.outgoing-row) .post-text").filter({hasText:"Private QA check"}).waitFor();
  await idle();
  await page.waitForFunction(() => document.activeElement === document.querySelector(".compose-bar textarea"));
  await open("builds");
  assert.equal(await draft.inputValue(), "Room check");
  assert.equal(await draft.getAttribute("placeholder"), "Message #builds · 2 chats…");
  await page.locator(".compose-bar input[type=file]").setInputFiles({
    name:"room.txt",mimeType:"text/plain",buffer:Buffer.from("synthetic"),
  });
  await page.locator(".send").click();
  const sent = page.locator(".feed .post:not(.outgoing-row)").filter({has:page.locator(".post-text").filter({hasText:"Room check"})});
  await sent.first().waitFor();
  await idle();
  assert.equal(await sent.count(),1);
  assert.equal(await sent.locator(".attachment").count(),1);
  assert.equal(await draft.inputValue(),"");
  await sent.locator(".post-text").click();
  await sent.locator("details[open]").waitFor();
  await sent.locator(".delivery").first().waitFor();
  assert.equal(await sent.locator(".delivery").count(),2);
  const builder = sent.locator(".delivery").filter({hasText:"#builder"});
  await builder.getByRole("button",{name:"Reply",exact:true}).click();
  assert.equal(await draft.getAttribute("placeholder"),"Reply only to #builder…");
  const source = page.locator(".compose-box .reply-source");
  assert.equal(await source.getAttribute("data-message"), await builder.getAttribute("data-id"));
  assert.equal(await source.locator("strong").innerText(),"#builder");
  assert.equal(await source.locator(".reply-excerpt").innerText(),"You · Room check");
  await draft.fill("Only for Builder");
  await sent.locator("summary").click();
  await source.click();
  await sent.locator("details[open]").waitFor();
  assert.equal(await builder.getAttribute("data-active"),"true");
  assert.equal(await draft.inputValue(),"Only for Builder");
  await page.getByRole("button",{name:"Cancel reply"}).click();
  assert.equal(await source.count(),0);
  assert.equal(await draft.getAttribute("aria-describedby"),null);
  assert.equal(await draft.getAttribute("placeholder"),"Message #builds · 2 chats…");
  assert.equal(await draft.inputValue(),"");
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"room.png")});
  await builder.getByRole("button",{name:"Reply",exact:true}).click();
  assert.equal(await draft.inputValue(),"Only for Builder");
  // Fail the first send transiently and then withhold the accepted message
  // from the tag room. A successful *stale* read must not remove the local row.
  await page.evaluate(() => {
    const send = window.gent.send;
    window.replyAttempts = [];
    window.roomRead = "stale";
    window.gent.send = async m => {
      const a = m.request?.action;
      const result = data => dispatchEvent(new CustomEvent("gent-message", {
        detail:{page:"inbox",ticket:m.ticket,...data},
      }));
      if (a?.kind === "reply" && a.text === "Only for Builder") {
        window.replyAttempts.push(JSON.stringify(a));
        if (window.replyAttempts.length === 1) return result({error:"Inbox busy. Try again."});
      }
      if (a?.kind === "activity" && a.tag === "builds" && window.roomRead) {
        if (window.roomRead === "failed") return result({error:"Fixture read interrupted"});
        const value = await window.fixtureInbox(m.request);
        value.result.messages = value.result.messages.filter(row => row.text !== "Only for Builder");
        return result(value);
      }
      return send(m);
    };
  });
  await draft.press("Enter");
  const inRoom = page.locator(".feed .post-text").filter({hasText:"Only for Builder"});
  const staged = page.locator(".feed .outgoing-row");
  assert.equal(await page.locator(".thread-back").count(),0);
  await staged.getByText(/Retrying/).waitFor();
  assert.equal(await inRoom.count(),1);
  assert.equal(await draft.getAttribute("placeholder"),"Message #builds · 2 chats…");
  assert.equal(await staged.locator(".quote").innerText().then(s => s.includes("Room check")),true);
  await draft.fill("Next room draft");
  await staged.getByText(/Accepted/).waitFor();
  await page.evaluate(() => window.gentInbox.load());
  assert.equal(await inRoom.count(),1);
  assert.equal(await draft.inputValue(),"Next room draft");
  await page.evaluate(() => {window.roomRead="failed"; return window.gentInbox.load();});
  assert.equal(await inRoom.count(),1);
  assert.equal(await staged.getByText("Retry",{exact:true}).count(),0);
  await page.evaluate(() => {window.roomRead=null;});
  await staged.waitFor({state:"detached",timeout:8000});
  assert.equal(await inRoom.count(),1);
  assert.equal(await draft.inputValue(),"Next room draft");
  const attempts = await page.evaluate(() => window.replyAttempts);
  assert.equal(attempts.length,2);
  assert.equal(attempts[0],attempts[1]);
  assert.equal(await page.locator(".feed > :last-child .post-text").innerText(),"Only for Builder");
  assert.equal(await side("builds").getAttribute("aria-current"), "true");
  assert.equal(JSON.parse(attempts[0]).message_id,await builder.getAttribute("data-id"));
  await draft.fill("");
  await sent.locator("details[open] summary").click();
  await page.locator(".feed .quote").filter({hasText:"Room check"}).click();
  assert.equal(await sent.evaluate(row => row.classList.contains("located")), true);
  assert.equal(await page.locator(".thread-link,.thread-back,.thread-feed").count(),0);
  assert.equal(await draft.getAttribute("placeholder"),"Message #builds · 2 chats…");
  await open("qa");
  assert.equal(await page.locator(".post-text").filter({hasText:"Only for Builder"}).count(),0);
  const menu = page.getByRole("menuitem"), dialog = page.getByRole("dialog");
  const direct = page.locator(".post-text").filter({hasText:"Private QA check"});
  await direct.click({button:"right"});
  await menu.getByText("Reply",{exact:true}).click();
  await idle();
  assert.equal(await draft.getAttribute("placeholder"), "Reply only to #qa…");
  await direct.click({button:"right"});
  // A dashboard refresh can rebuild the inspector between opening a menu
  // and selecting an action. Keep the original message and keyboard focus.
  await page.evaluate(() => window.gentCenter.paintDock());
  assert.equal(await menu.getByText("Delete message…").isVisible(), true);
  assert.equal(await menu.first().evaluate(item => item === document.activeElement), true);
  await menu.getByText("Delete message…").click();
  assert.match(await dialog.innerText(), /Private QA check/);
  await dialog.getByText("Delete message", {exact:true}).click();
  await direct.waitFor({state:"detached"});
  await idle();
  assert.equal(await draft.getAttribute("placeholder"), "Message #qa…");
  await open("all-messages");
  await sent.locator(".post-text").click({button:"right"});
  await menu.getByText("Delete 2 copies…").click();
  await dialog.getByText("Delete 2 copies", {exact:true}).click();
  await sent.waitFor({state:"detached"});
  await idle();
  await open("builds");
  assert.equal(await sent.count(),0);
  assert.equal(await page.locator(".post-text").filter({hasText:"Only for Builder"}).count(),1);
  await page.locator(".feed .quote.unavailable").filter({hasText:"Original message unavailable"}).waitFor();
  assert.equal(await page.locator(".feed .quote").filter({hasText:"Room check"}).count(),0);
  console.log("Direct chat, shared tag, drafts, attachments, scoped replies and deletion passed");
}

async function directMessages(page) {
  // QA has a history but no subscription or chat tag. Opening its directory
  // row must not target the last message or change settings on its own.
  const id = await page.evaluate(async () => {
    const {result: settings} = await window.fixtureInbox({action:{kind:"settings"}});
    const chat = Object.keys(settings.chats).find(id => settings.chats[id].chat_tag?.name === "qa");
    const result = await window.fixtureInbox({action:{
      kind:"delete_tag", name:"qa", expected:settings.tag_versions.qa, chat,
    }});
    if (result.error) throw Error(result.error);
    return chat;
  });
  await page.locator("#tab-chats").click();
  const row = page.locator('#chats-directory tr[data-id="' + id + '"]');
  const draft = page.locator(".compose-bar textarea");
  await row.locator(".chat-name").press("Enter");
  await page.getByText("Direct to QA", {exact:true}).waitFor();
  assert.equal(await draft.getAttribute("placeholder"), "Message QA…");
  assert.equal(await page.evaluate(async id =>
    (await window.fixtureInbox({action:{kind:"settings"}})).result.chats[id], id), undefined);
  await draft.fill("Directory question");
  await page.locator("#side-list button").filter({hasText:"Builder"}).last().click();
  await page.getByText("Direct to Builder", {exact:true}).waitFor();
  assert.equal(await draft.inputValue(), "");
  await page.locator("#side-list button").filter({hasText:"QA"}).last().click();
  await page.getByText("Direct to QA", {exact:true}).waitFor();
  assert.equal(await draft.inputValue(), "Directory question");
  await page.locator(".compose-bar input[type=file]").setInputFiles({
    name:"direct.txt",mimeType:"text/plain",buffer:Buffer.from("synthetic"),
  });
  await draft.press("Enter");
  const post = page.locator(".feed .post:not(.outgoing-row)").filter({hasText:"Directory question"});
  await post.first().waitFor();
  assert.equal(await post.count(),1);
  assert.equal(await post.locator(".attachment").count(),1);
  await dragCopy(page, post.locator(".post-text"), "Directory");
  await page.getByRole("button",{name:"Replies in #qa"}).click();
  await page.locator('#side-list .side-option[aria-current="true"]').filter({hasText:"qa"}).waitFor();
  await post.waitFor();
  assert.equal(await draft.getAttribute("placeholder"), "Message #qa…");
  assert.equal(await draft.inputValue(),"");
  assert.equal(await page.evaluate(async id =>
    (await window.fixtureInbox({action:{kind:"settings"}})).result.chats[id].chat_tag.disabled, id), true);
  console.log("Directory direct send, draft isolation and chat-tag navigation passed");
}

async function delayedActions(page) {
  // Hold the supervisor response until we have typed, navigated and
  // confirmed the local presentation. No wall-clock threshold or sleeps.
  const draft = page.locator(".compose-bar textarea");
  const side = name => page.locator("#side-list .side-option").filter({hasText:name});
  const idle = () => page.locator('#refresh[aria-busy="false"]').waitFor();
  const posts = text => page.locator(".feed .post-text").filter({hasText:text});
  const outgoing = page.locator(".outgoing-row");
  const hold = async kind => page.evaluate(kind => {
    const send = window.gent.send;
    window.gent.send = async m => {
      if ((m.request?.chunk ? "chunk" : m.request?.action?.kind) !== kind) return send(m);
      window.gent.send = send;
      window.heldRequestId = m.request.action?.request_id;
      const ok = await new Promise(resolve => { window.finishAction = resolve; });
      delete window.finishAction;
      if (ok) return send(m);
      dispatchEvent(new CustomEvent("gent-message", {
        detail:{page:"inbox", ticket:m.ticket, error:"Fixture refused " + kind},
      }));
    };
  }, kind);
  const finish = async (ok = true) => {
    await page.waitForFunction(() => !!window.finishAction);
    await page.evaluate(ok => window.finishAction(ok), ok);
  };
  await idle();
  await page.evaluate(() => {
    const send = window.gent.send;
    window.directRequests = [];
    window.gent.send = async m => {
      const a = m.request?.action;
      if (a?.kind === "direct") window.directRequests.push(a.request_id);
      return send(m);
    };
  });
  await draft.fill("Room draft");
  await hold("activity");
  await page.evaluate(() => { void window.gentInbox.load(); });
  await page.waitForFunction(() => !!window.finishAction);
  const direct = page.locator(".post").filter({has:page.locator(".post-text").filter({hasText:"Directory question"})});
  const reply = direct.getByRole("button",{name:"Reply", exact:true});
  await reply.click();
  assert.equal(await draft.inputValue(), "");
  await draft.fill("Reply draft");
  await draft.press("Escape");
  assert.equal(await draft.inputValue(), "Room draft");
  await reply.click();
  assert.equal(await draft.inputValue(), "Reply draft");
  await finish();
  await idle();
  assert.equal(await draft.inputValue(), "Reply draft");
  await draft.press("Escape");
  assert.equal(await draft.inputValue(), "Room draft");
  await side("builder").click();
  await idle();
  const flag = page.locator('.feed .completion').last();
  assert.equal(await flag.locator("svg").count(),1);
  const initial = await flag.isChecked();
  const post = page.locator(".feed .post").filter({has:page.locator(".completion")}).last();
  const reactions = post.locator(".reactions");
  const react = async name => {
    await post.hover();
    await reactions.getByRole("button", {name:"React with " + name}).click();
  };
  const shown = () => reactions.locator("button").evaluateAll(buttons => buttons.filter(b =>
    getComputedStyle(b).opacity !== "0" && getComputedStyle(b).pointerEvents !== "none"
  ).map(b => b.textContent));
  const leave = () => page.mouse.move(10, 10);
  const selected = () => reactions.locator("[aria-pressed=true]").allTextContents();
  await leave();
  assert.deepEqual(await shown(), await selected());
  await post.locator(".post-text").focus();
  await page.keyboard.press("Tab");
  await reactions.locator("button").first().focus();
  assert.deepEqual(await shown(), ["👍","💯","✅"]);
  await reactions.locator("button").first().blur();
  const height = (await post.boundingBox()).height;
  await post.hover();
  assert.deepEqual(await shown(), ["👍","💯","✅"]);
  assert.equal((await post.boundingBox()).height, height);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS, "reaction-hover.png")});
  await hold("react");
  await react("thumbs up");
  assert.deepEqual(await selected(), ["👍"]);
  await leave();
  assert.deepEqual(await shown(), ["👍"]);
  await react("100");
  assert.deepEqual(await selected(), ["💯"]);
  await finish();
  await post.locator('.reactions[aria-busy=false] [data-emoji="💯"][aria-pressed=true]').waitFor();
  await page.evaluate(() => window.gentInbox.load());
  assert.deepEqual(await selected(), ["💯"]);
  assert.equal(await flag.isChecked(), initial);
  await hold("react");
  await react("check mark");
  assert.deepEqual(await selected(), ["✅"]);
  await finish(false);
  await page.locator("#inbox .error").filter({hasText:"Fixture refused react"}).waitFor();
  assert.deepEqual(await selected(), ["💯"]);
  await react("100");
  await post.locator('.reactions[aria-busy=false] [data-emoji="💯"][aria-pressed=false]').waitFor();
  assert.deepEqual(await selected(), []);
  await leave();
  assert.deepEqual(await shown(), []);
  await hold("handle");
  await flag.click();
  await page.waitForFunction(() => !!window.finishAction);
  assert.equal(await flag.isChecked(), !initial);
  await flag.click();
  assert.equal(await flag.isChecked(), initial);
  await finish();
  await page.locator('.feed .completion[aria-busy=true]').waitFor({state:"detached"});
  await page.evaluate(() => window.gentInbox.load());
  assert.equal(await flag.isChecked(), initial);
  await hold("handle");
  await flag.click();
  await finish(false);
  await page.locator("#inbox .error").filter({hasText:"Fixture refused"}).waitFor();
  assert.equal(await flag.isChecked(), initial);
  await side("qa").click();
  await idle();
  await hold("direct");
  await draft.fill("Slow first");
  await draft.press("Enter");
  await outgoing.filter({hasText:"Slow first"}).waitFor();
  assert.equal(await posts("Slow first").count(), 1);
  assert.equal(await draft.inputValue(), "");
  assert.equal(await draft.evaluate(n => n === document.activeElement && !n.closest("[inert]")),true);
  await draft.fill("Fast second");
  await draft.press("Enter");
  await outgoing.filter({hasText:"Fast second"}).waitFor();
  assert.deepEqual((await page.locator(".feed .post-text").allTextContents()).slice(-2), ["Slow first","Fast second"]);
  await draft.fill("Third draft");
  await side("builder").click();
  await idle();
  assert.equal(await outgoing.count(),0);
  await draft.fill("Different chat");
  await finish();
  await page.waitForFunction(() => window.directRequests.length === 2);
  assert.equal(await draft.inputValue(),"Different chat");
  await side("qa").click();
  await posts("Fast second").waitFor();
  assert.equal(await draft.inputValue(),"Third draft");
  assert.deepEqual((await page.locator(".post-text").allTextContents()).slice(-2), ["Slow first","Fast second"]);
  await hold("direct");
  await draft.fill("Rejected once");
  await draft.press("Enter");
  await draft.fill("Keep while retrying");
  await finish(false);
  await outgoing.getByText("Fixture refused direct").waitFor();
  const firstId = await page.evaluate(() => window.heldRequestId);
  await outgoing.getByRole("button",{name:"Retry"}).click();
  await page.locator(".feed .post:not(.outgoing-row) .post-text").filter({hasText:"Rejected once"}).waitFor();
  assert.equal(await draft.inputValue(),"Keep while retrying");
  assert.equal(await page.evaluate(() => window.directRequests.at(-1)), firstId);

  for (const success of [false, true]) {
    await idle();
    await hold("delete_messages");
    await posts("Rejected once").click({button:"right"});
    await page.getByRole("menuitem",{name:"Delete message…"}).click();
    await page.getByRole("dialog").getByText("Delete message",{exact:true}).click();
    await page.getByText("Deleting…",{exact:true}).waitFor();
    assert.equal(await page.getByRole("dialog").count(),0);
    assert.equal(await posts("Rejected once").count(),0);
    await draft.fill("Still typing");
    await page.evaluate(() => window.gentInbox.load());
    assert.equal(await posts("Rejected once").count(),0);
    await finish(success);
    await page.getByText("Deleting…",{exact:true}).waitFor({state:"hidden"});
    if (!success) await posts("Rejected once").waitFor();
    assert.equal(await draft.inputValue(),"Still typing");
  }
  await page.evaluate(() => window.gentInbox.load());
  assert.equal(await posts("Rejected once").count(),0);
  // While QA's upload is waiting, send text in Builder's room. Reopening
  // the failed submission must preserve both the file and any newer draft.
  await hold("chunk");
  await draft.fill("Attachment for QA");
  await page.locator(".compose-bar input[type=file]").setInputFiles({
    name:"waiting.txt", mimeType:"text/plain", buffer:Buffer.alloc(196609, 97),
  });
  await draft.press("Enter");
  await outgoing.filter({hasText:"Uploading waiting.txt"}).waitFor();
  await draft.fill("Later draft");
  await side("builder").click();
  await idle();
  assert.equal(await draft.inputValue(), "Different chat");
  await draft.press("Enter");
  await posts("Different chat").waitFor();
  await outgoing.waitFor({state:"detached"});
  await finish(false);
  await side("qa").click();
  await outgoing.filter({hasText:"Fixture refused chunk"}).waitFor();
  await outgoing.getByRole("button",{name:"Edit"}).click();
  assert.equal(await draft.inputValue(),"Later draft");
  await draft.fill("");
  await outgoing.getByRole("button",{name:"Edit"}).click();
  assert.equal(await draft.inputValue(),"Attachment for QA");
  await page.getByRole("button",{name:"Remove waiting.txt"}).waitFor();
  await draft.press("Enter");
  await posts("Attachment for QA").waitFor();
  await outgoing.waitFor({state:"detached"});

  // Simulate a lost bridge response after the daemon has accepted the
  // request. A poll must clear the local copy even before the timeout.
  await hold("direct");
  await draft.fill("Accepted before receipt");
  await draft.press("Enter");
  await page.waitForFunction(() => !!window.finishAction);
  await draft.fill("Do not replace this");
  await page.evaluate(async () => {
    const {result} = await window.fixtureInbox({action:{kind:"settings"}});
    const chat = Object.keys(result.chats).find(id => result.chats[id].chat_tag?.name === "qa");
    const sent = await window.fixtureInbox({action:{
      kind:"direct",chat,inbox:result.inbox,request_id:window.heldRequestId,text:"Accepted before receipt",
    }});
    if (sent.error) throw Error(sent.error);
    await window.gentInbox.load();
  });
  assert.equal(await outgoing.count(), 0);
  assert.equal(await posts("Accepted before receipt").count(), 1);
  assert.equal(await draft.inputValue(), "Do not replace this");
  await draft.fill("After lost receipt");
  await draft.press("Enter");
  await page.locator(".feed .post:not(.outgoing-row) .post-text").filter({hasText:"After lost receipt"}).waitFor();
  await finish(false);
  await outgoing.waitFor({state:"detached"});
  assert.equal(await posts("Accepted before receipt").count(), 1);
  console.log("Delayed sends, separate drafts, retries, attachment recovery, lost receipts and deletion rollback passed");
}

async function desktop() {
  const ui = path.resolve("crates/gent-link/src/desktop/tauri/ui");
  const base = "http://127.0.0.1:" + process.argv[2];
  const key = fs.readFileSync(process.argv[3], "utf8").trim();
  const page = await browser.newPage({ viewport: { width: 1440, height: 916 }, colorScheme: "dark" });
  const errors = [];
  page.setDefaultTimeout(5000);
  page.on("pageerror", (e) => errors.push(e.message));
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === "/api") return route.continue();
    const file = path.join(ui, url.pathname === "/" ? "index.html" : url.pathname.slice(1));
    return fs.existsSync(file) ? route.fulfill({ path: file }) : route.abort();
  });
  await page.addInitScript(
    ({ key, volumes }) => {
      const emit = (detail) => dispatchEvent(new CustomEvent("gent-message", { detail }));
      const action = async (request) => {
        const reply = await fetch("/api", {
          method: "POST",
          headers: { "Content-Type": "application/json", Authorization: "Bearer " + key },
          body: JSON.stringify(request),
        });
        return reply.json();
      };
      window.fixtureInbox = action;
      window.gent = {
        ready: async () => {
          emit({ show: true, visible: true, tab: "inbox" });
          emit({ page: "center", appearance: "system", pins: [], stack: false,
            widths: JSON.parse(sessionStorage.getItem("widths") || "{}"),
            grid_scope: "test", grids: JSON.parse(sessionStorage.getItem("grids") || "[]") });
        },
        setDashboardFullscreen: async (active) => emit({ dashboard_fullscreen: active }),
        board: async (html) => URL.createObjectURL(new Blob([html], { type: "text/html" })),
        releaseBoard: async (url) => URL.revokeObjectURL(url),
        displays: async () => ["Display 1", "Display 2"],
        openDashboard: async (...args) => { window.lastOpened = args; },
        openView: async (...args) => { window.lastOpened = args; },
        send: async (message) => {
          const { op, ticket, request, edit } = message;
          if (op === "about") return emit({ page: "about", detail: "Fixture" });
          if (op === "check_update" || op === "install_update") {
            (window.updateRequests ??= []).push(message);
            return;
          }
          if (op === "center" && edit?.kind === "grids") {
            sessionStorage.setItem("grids", JSON.stringify(edit.grids));
            return emit({ page: "center", grids_saved: true });
          }
          if (op === "center" && edit?.kind === "resize") {
            const widths = JSON.parse(sessionStorage.getItem("widths") || "{}");
            widths[edit.panel] = edit.width;
            sessionStorage.setItem("widths", JSON.stringify(widths));
            return emit({ page: "center", resized: true });
          }
          if (op === "human") {
            // Native-only requests never go to the paired web client.
            if (request.action?.kind === "profile")
              return emit({page:"inbox",ticket,result:structuredClone(window.fixtureOwner)});
            if (request.action?.kind === "set_profile") {
              const a = request.action;
              if (a.inbox !== window.fixtureOwner.inbox || a.expected !== window.fixtureOwner.version)
                return emit({page:"inbox",ticket,error:"Profile changed. Reload before saving."});
              window.fixtureOwner = {inbox:a.inbox,version:crypto.randomUUID(),profile:a.profile};
              return emit({page:"inbox",ticket,result:structuredClone(window.fixtureOwner)});
            }
            const value = request.desktop_cursor ? { result: { previous: 100000 } } :
              request.previews ? { result: true } : await action(request);
            if (request.action?.kind === "revision" && value.result) {
              window.fixtureOwner ??= {inbox:value.result.inbox,version:"",profile:{username:"test-user"}};
              value.result.owner_version = window.fixtureOwner.version;
            }
            emit({ page: "inbox", ticket, ...value });
          }
          if (op === "dashboard" || op === "chats") {
            const { result: chats } = await action("directory");
            if (op === "chats") {
              if (chats.some(m => "gent_volume" in m))
                throw new Error("The Inbox chat picker should not change with message volume");
              const now = Math.floor(Date.now() / 1000);
              return emit({
                page: "chats",
                rows: [
                  ...chats.map((m) => ({ ...m, state: "Registered", gent_volume: volumes[m.id] })),
                  { id: "native", name: "Native only", state: "Registered", last_activity_at: now },
                  { id: "wake", name: "Wake only", state: "Registered", last_gent_message_at: now,
                    has_gent_messages: true, gent_volume: {latest: 0, day: 0, week: 0, month: 0, total: 0} },
                  ...[
                    ["Busy", 86340, 300, 400, 500, 600],
                    ["Recent", 1, 2, 9, 999, 1024],
                    ["Weekly", 86400, 0, 40, 60, 80],
                    ["Weekly busy", 6*86400, 0, 50, 55, 70],
                    ["Monthly", 7*86400, 0, 0, 4, 100],
                    ["Archive", 30*86400, 0, 0, 0, 10000],
                  ].map(([name, age, day, week, month, total]) => ({
                    id: name, name, state: "Registered", gent_volume: {latest: now-age, day, week, month, total},
                  })),
                  { id: "unknown", name: "Unknown", state: "Registered" },
                  { id: "revoked", name: "Former", state: "Revoked", last_activity_at: now },
                ],
              });
            }
            const agent = chats.find((m) => m.name === "Builder").id;
            const html =
              '<!doctype html><!--gent-compact:{"label":"<b>Tests</b>","value":"12/12","series":[0,5,12]}--><p>Board</p>';
            emit({
              page: "dashboard",
              rows: window.fixtureBoards || [
                {
                  agent,
                  chat: "Builder",
                  revision: 1,
                  updated_at: 1788600000,
                  board: { html, title: "Build results" },
                },
              ],
            });
          }
        },
      };
    },
    { key, volumes: JSON.parse(process.argv[5]) },
  );
  await page.goto(base);
  await page.locator(".feed .post").first().waitFor();
  const customized = '.avatar[data-icon="git-branch"][data-color="amber"]';
  await page.locator(".feed .post > " + customized + " svg path").first().waitFor();
  assert.equal(await page.locator(".avatar.own[data-avatar]").count(), 0);
  const catalog = JSON.parse(process.argv[4]);
  assert.ok(catalog.includes("auto"));
  assert.equal(catalog.length, new Set(catalog).size);
  const missing = await page.evaluate((names) =>
    names.filter((name) => name !== "auto" && !window.gentIcons.icon(name).childElementCount), catalog);
  assert.deepEqual(missing, []);
  await resizePanels(page);
  await dashboardViews(page);
  await desktopUpdates(page);
  await desktopMenus(page);
  await inboxNavigation(page);
  const search = page.locator("#activity-search");
  await search.fill("skipping");
  await page.locator(".feed .post").last().filter({ hasText: "Skipping tests." }).waitFor();
  await page.waitForFunction(() => document.querySelectorAll(".feed .post").length === 1);
  const follow = page.locator(".feed .post").filter({has:page.locator(".post-text").filter({hasText:"Skipping tests."})});
  const input = page.locator(".compose-bar textarea");
  await follow.getByRole("button",{name:"Reply",exact:true}).click();
  await input.fill("Keep this draft");
  await follow.hover();
  await follow.getByRole("button", {name:"React with thumbs up"}).click();
  await follow.locator('.reactions[aria-busy=false] [aria-pressed=true]').waitFor();
  await page.mouse.move(10,10);
  assert.deepEqual(await follow.locator(".reactions button").evaluateAll(buttons =>
    buttons.filter(b => getComputedStyle(b).opacity !== "0").map(b => b.textContent)), ["👍"]);
  await page.evaluate(() => window.gentInbox.load());
  assert.equal(await input.inputValue(), "Keep this draft");
  const replySource = page.locator(".compose-box .reply-source");
  assert.equal(await replySource.getAttribute("data-message"),await follow.getAttribute("data-id"));
  assert.equal(await input.getAttribute("aria-describedby"),"reply-details");
  assert.equal(await replySource.locator(".reply-excerpt").innerText(),"Skipping tests.");
  assert.equal(await replySource.locator("time").innerText(),await follow.locator("time").innerText());
  assert.equal(await follow.locator(".reactions [aria-pressed=true]").innerText(),"👍");
  const back = page.locator("#go-back");
  const quote = follow.locator(".quote");
  assert.match(await quote.innerText(), /No/);
  assert.equal(await quote.locator("strong.owner-name").count(),1);
  await quote.click();
  const parent = page.locator(".feed .post.located");
  await parent.locator(".post-text").filter({hasText:"No"}).waitFor();
  assert.equal(await parent.locator(".reactions").count(),0);
  assert.match(await parent.locator(".quote").innerText(), /Run tests/);
  const answerId = await parent.getAttribute("data-id");
  const originalId = await page.evaluate(async id => {
    const {result} = await window.fixtureInbox({action:{kind:"activity"}});
    return result.messages.find(m => m.id === id).reply_to;
  }, answerId);
  assert.equal(await search.inputValue(),"");
  assert.equal(await page.locator(".thread-feed,.thread-heading,.thread-link").count(),0);
  assert.ok(await page.locator(".feed .post").count() > 3);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"timeline.png")});
  await page.setViewportSize({width:460, height:440});
  await follow.locator(".post-text").scrollIntoViewIfNeeded();
  assert.equal(await page.locator(".feed").evaluate(n => n.scrollWidth <= n.clientWidth), true);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"timeline-small.png")});
  await page.setViewportSize({width:1440, height:916});
  await dragCopy(page, page.locator(".feed .post-text p").filter({hasText:"Skipping tests."}), "Skipping");
  await back.click();
  await page.locator(".compose-bar textarea").waitFor();
  assert.equal(await search.inputValue(), "skipping");
  assert.equal(await page.locator(".feed .post").count(), 1);
  assert.equal(await input.inputValue(), "Keep this draft");
  await page.locator("#go-forward").click();
  await page.locator(".feed .post-text").filter({hasText:"Tell me more"}).waitFor();
  await back.click();
  await input.waitFor();
  assert.equal(await input.inputValue(), "Keep this draft");
  await page.locator("#dock .compact-board").waitFor();
  assert.equal(await page.locator(".compact-board b").count(), 0);
  assert.equal(await page.locator(".compact-board svg[role=img]").count(), 1);
  await page.getByRole("button", { name: "Open dashboard", exact: true }).click();
  await page.getByText("Compact view", { exact: true }).click();
  await page.locator("#compact-wall .compact-board").waitFor();
  await page.getByText("Full view", { exact: true }).click();
  await page.locator("#tab-inbox").click();
  await page.waitForFunction(
    () => document.querySelector(".compose-bar textarea")?.value === "Keep this draft",
  );
  await input.fill("   ");
  assert.equal(await page.locator(".send").isDisabled(), true);
  await page
    .locator(".compose-bar input[type=file]")
    .setInputFiles({ name: "extra.txt", mimeType: "text/plain", buffer: Buffer.from("report") });
  await page.locator(".send").click();
  await search.fill("");
  const attached = page.locator(".feed .post:not(.outgoing-row)").filter({has:page.locator(".post-text").filter({hasText:"Attached extra.txt"})});
  await attached.waitFor();
  assert.equal(await attached.count(),1);
  assert.match(await attached.locator(".quote").innerText(), /Skipping tests/);
  await attached.locator(".quote").click();
  await follow.locator(".post-text").waitFor();
  assert.equal(await follow.evaluate(el => el.classList.contains("located")),true);
  await page.locator('#side-list [title="Needs input"]').click();
  // The cached root can be replaced by the full question row during
  // the initial refresh. Measure the control on the live row.
  await page.locator('#refresh[aria-busy="false"]').waitFor();
  const answered = page.locator('.feed .post[data-id="' + originalId + '"]');
  const handled = answered.getByRole("checkbox", {name:"Handled",exact:true});
  const answer = page.locator('.feed .post[data-id="' + answerId + '"]');
  async function checkAnswers() {
    for (const row of [answer, follow, attached]) {
      await row.waitFor({state:"attached"});
      assert.equal(await row.count(),1);
      assert.equal(await row.locator(".completion").count(),0);
    }
  }
  assert.equal(await answered.getByRole("checkbox", {name:"Read",exact:true}).count(), 0);
  await answered.getByText("Answered", {exact:true}).waitFor();
  await checkAnswers();
  // Two messages in one chat have the same recipient. Selecting either one
  // must change the quoted message and its draft together, even at phone width.
  await answered.getByRole("button",{name:"Reply",exact:true}).click();
  await input.fill("Draft for the question");
  await follow.getByRole("button",{name:"Reply",exact:true}).click();
  assert.equal(await input.inputValue(),"");
  await input.fill("Draft for the follow-up");
  await page.setViewportSize({width:380,height:520});
  await page.evaluate(() => window.gentInbox.load());
  await replySource.locator(".reply-excerpt").waitFor();
  assert.equal(await replySource.locator(".reply-excerpt").innerText(),"Skipping tests.");
  assert.equal(await replySource.locator("strong").innerText(),"#builder");
  await input.evaluate(el => el.setSelectionRange(3,7));
  await replySource.click();
  assert.equal(await follow.evaluate(el => el.classList.contains("located")),true);
  assert.deepEqual(await input.evaluate(el=>[document.activeElement===el,el.value,el.selectionStart,el.selectionEnd]),
    [true,"Draft for the follow-up",3,7]);
  assert.equal(await page.locator(".compose-area").evaluate(el=>el.scrollWidth<=el.clientWidth),true);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"reply-narrow.png")});
  await page.setViewportSize({width:1440,height:916});
  await answered.getByRole("button",{name:"Reply",exact:true}).click();
  assert.equal(await input.inputValue(),"Draft for the question");
  assert.equal(await replySource.getAttribute("data-message"), originalId);
  assert.equal(await replySource.locator(".reply-excerpt").innerText(),"Run tests?");
  await input.press("Escape");
  assert.equal(await replySource.count(),0);
  console.log("Desktop reply context, quote jump, caret and independent drafts passed");
  await attached.locator(".quote").click();
  assert.equal(await follow.evaluate(el => el.classList.contains("located")),true);
  assert.equal(await page.locator('#side-list [title="Needs input"][aria-current=true]').count(),1);
  await answered.getByRole("button",{name:"Show in timeline"}).click();
  await page.locator('.post.located[data-id="' + originalId + '"]').waitFor();
  await page.locator("#go-back").click();
  await page.locator('#side-list [title="Needs input"][aria-current=true]').waitFor();
  await page.locator('#refresh[aria-busy="false"]').waitFor();
  await checkAnswers();
  assert.equal(await handled.isChecked(),true);
  assert((await handled.boundingBox()).width >= 32);
  await handled.uncheck();
  await answered.getByText("Follow-up", {exact:true}).waitFor();
  await checkAnswers();
  assert.equal(await answered.locator(".inline-choices").count(),0);
  await handled.check();
  await answered.getByText("Answered", {exact:true}).waitFor();
  await page.locator('#side-list [title="all-messages"]').click();
  const rail = page.locator("#rail [role=tab]");
  assert.deepEqual(await rail.evaluateAll(tabs => tabs.slice(0, 4).map(t => t.id)),
    ["tab-inbox", "tab-dashboard", "tab-chats", "tab-triggers"]);
  await page.locator("#tab-inbox").press("ArrowDown");
  assert.equal(await page.locator("#tab-dashboard:focus").getAttribute("aria-selected"), "true");
  await page.keyboard.press("ArrowDown");
  assert.equal(await page.locator("#tab-chats:focus").getAttribute("aria-selected"), "true");
  const active = page.locator("#active-chats strong");
  const directory = page.locator("#chats-directory");
  await active.filter({ hasText: "Builder" }).waitFor();
  for (const where of ["#active-chats", "#side-list", "#chats-directory tbody"])
    await page.locator(where + " " + customized + " svg path").first().waitFor();
  assert.deepEqual(await directory.locator("h2").allTextContents(), ["Gent-active chats", "All chats"]);
  assert.deepEqual(await page.locator("#side-list h4").allTextContents(), ["Gent-active chats", "All chats"]);
  const periods = ["Past 24 hours", "Past 7 days", "Past 30 days", "All time"];
  assert.deepEqual(await page.locator("#active-chats h3").allTextContents(), periods);
  assert.deepEqual(await page.locator("#side-list .chat-window").allTextContents(), periods);
  const order = await active.allTextContents();
  assert.equal(order[0], "Busy");
  assert.deepEqual(order.slice(-4), ["Weekly busy", "Weekly", "Monthly", "Archive"]);
  assert.deepEqual(order.slice(1, 4).sort(), ["Builder", "QA", "Recent"]);
  assert.deepEqual(await page.locator("#side-list [data-chat] > span:nth-child(2)").allTextContents()
      .then(labels => labels.slice(0, order.length)), order);
  assert.equal(await page.locator("#active-chats .chat-count span").first().textContent(), "300 messages");
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({path: path.join(process.env.INBOX_SCREENSHOTS,"groups.png")});
  const group = page.locator("#side-list h4 button").first();
  await group.click();
  assert.equal(await group.getAttribute("aria-expanded"), "false");
  assert.equal(await page.locator("#side-list button:visible").filter({ hasText: "Builder" }).count(), 1);
  await group.click();
  await page.evaluate(() => {
    const now = Date.now;
    Date.now = () => now() + 61_000;
    document.querySelector("#chats-directory input[type=search]").dispatchEvent(new Event("input"));
    Date.now = now;
  });
  assert.equal(await page.locator("#active-chats h3").nth(1).evaluate(h => h.nextElementSibling.dataset.chat), "Busy");
  assert.equal(await directory.locator("tbody tr").count(), 11);
  await directory.getByRole("checkbox").check();
  assert.equal(await directory.locator("tbody tr").count(), 12);
  assert.equal(await active.count(), 8);
  const filter = directory.getByRole("searchbox");
  await filter.fill("Native only");
  assert.equal(await active.count(), 0);
  assert.equal(await directory.locator("tbody tr").count(), 1);
  await filter.fill("");
  await directory.getByRole("button", { name: "Chat", exact: true }).click();
  assert.deepEqual(await active.allTextContents(), order);
  for (const target of [active, directory.locator("tbody td:first-child"), page.locator("#side-list [data-chat]")]) {
    await target.filter({hasText:"Builder"}).first().click({button:"right"});
    assert.deepEqual(await page.getByRole("menuitem").allTextContents(), ["Open conversation", "Inbox settings…"]);
    await page.keyboard.press("Escape");
  }
  assert.equal(await inboxCog(page).isVisible(), false);
  await active.filter({ hasText: "Builder" }).click();
  await page.locator(".chat-heading h1").filter({ hasText: "Builder" }).waitFor();
  await page.setViewportSize({width:801, height:610});
  await page.locator("#sidebar").waitFor();
  assert.equal(await page.locator("#breadcrumb strong").evaluate(title =>
    title.offsetWidth >= title.scrollWidth &&
    title.getBoundingClientRect().right <= document.querySelector("#search-box").getBoundingClientRect().left
  ), true);
  if (process.env.INBOX_SCREENSHOTS)
    await page.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"chat-medium.png")});
  await page.setViewportSize({width:1440, height:916});
  await page.locator("#side-list button").filter({ hasText: "Builder" }).last().click();
  await page.locator(".feed .post").first().waitFor();
  await page.getByRole("button", { name: "Control Center", exact: true }).click();
  await page.locator("#dock .quick-row").first().waitFor();
  await dragCopy(page, page.locator("#dock .quick-row p").first(), null, () =>
    page.evaluate(async () => {
      // Force a refresh while the initial text selection is still collapsed.
      const original = document.querySelector("#dock .quick-row p");
      window.gentInbox.desktop.invalidate();
      await window.gentInbox.desktop.sync((await window.fixtureInbox({action:{kind:"revision"}})).result);
      window.gentCenter.paintDock();
      if (!original.isConnected) throw Error("Replaced the active drag target");
      window.dragTarget = original;
    }));
  await page.waitForFunction(() => !window.dragTarget.isConnected);
  await page.locator("#dock .quick-row .open-message").first().press("Shift+F10");
  await page.evaluate(() => window.gentCenter.paintDock());
  assert.equal(await page.getByRole("menuitem", {name:"Show in Inbox"}).isVisible(), true);
  // Hide the opener without an outside pointer event.
  await page.getByRole("button", { name:"Control Center", exact:true }).evaluate(button => button.click());
  await page.getByRole("menu").waitFor({state:"detached"});
  await inboxCog(page).click();
  await checkInboxSettings(page, 2);
  assert.equal(await page.getByLabel("Chat tag", {exact:true}).inputValue(), "builder");
  await page.emulateMedia({ colorScheme: "light" });
  await page.waitForFunction(() => document.documentElement.dataset.theme === "light");
  await page.setViewportSize({ width: 460, height: 440 });
  await page.locator("#sidebar").waitFor({ state: "hidden" });
  assert.equal(await page.locator(".ib-settings").evaluate(grid => grid.scrollWidth <= grid.clientWidth), true);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await deleteTags(page);
  await roomMessages(page);
  await directMessages(page);
  await delayedActions(page);
  await messageFormatting(page, dragCopy);
  await ownerProfile(page);
  await startup(page);
  await macNotifications(page);
  assert.deepEqual(errors, []);
  await page.close();
  console.log("Control Center filters, drafts, inline replies, dashboard, attachment, chat and theme passed");
}

async function alerts() {
  const base = "http://127.0.0.1:12867/";
  const ui = path.resolve("crates/gent-link/src/desktop/tauri/ui");

  for (const mobile of [false, true]) {
    const page = await browser.newPage({
      viewport: mobile ? { width: 390, height: 844 } : { width: 1160, height: 850 },
    });
    page.setDefaultTimeout(4500);
    const notifications = [];
    const pending = [],
      replies = [],
      errors = [];
    let revision = 0,
      handling = 0,
      cursor = 0;
    const settings = () => ({
      revision,
      question_replies:true,
      handling_revision:handling,
      inbox: "test",
      tags: { general: {}, "all-messages": {} },
      tag_versions: {builder:"test-version"},
      chats: {builder: {chat_tag: {name:"builder",color:"blue"},tags:[]}},
      hosts: [],
      catch_all: false,
    });
    let postedAt = 1788600000;
    const post = (text, form = false) => {
      const id = randomUUID(),
        fields = [{ label: text, id: "choice", kind: "yes_no" }];
      if (form) fields.push({ label: "Notes", id: "note", kind: "text" });
      const m = {
        id,
        thread: id,
        chat: "builder",
        at: postedAt,
        seq: ++revision,
        read: false,
        name: "Release",
        question: true,
        needs_input: true,
        user: false,
        notify: true,
        fields,
        text,
        tags: ["general", "work"],
        attachments: [],
      };
      pending.unshift(m);
      return m;
    };
    const entry = privateFixture();
    let limit = Infinity;
    const handle = (req) => {
      if (req.secret_review || req.secret_submit || req.secret_view) return entry.handle(req);
      if (req === "directory") return [];
      if (req.notice) {
        notifications.push(req.notice);
        return true;
      }
      if (req.desktop_cursor) {
        const previous = cursor;
        cursor = Math.max(cursor, req.desktop_cursor.through || 0);
        return { previous };
      }
      const a = req.action;
      if (!a) return {};
      if (["revision", "settings"].includes(a.kind)) return settings();
      if (a.kind === "overview") return {
        inbox:"test", revision, handling_revision:handling, pending:pending.filter(m => m.needs_input).length,
        unread:pending.filter(m => !m.user && !m.read).length,
      };
      if (a.kind === "list" || a.kind === "activity") {
        const messages = pending.filter(m => (!a.thread || a.thread === m.thread) &&
            (!a.unread || (!m.user && !m.read)) &&
            (!a.roots || m.thread === m.id) && (!a.after || m.seq < a.after))
          .map(m => m.question || m.secret_entry ? {...m,handled:!m.needs_input} : m)
          .filter(m => a.handled == null || m.handled === a.handled)
          .filter(m => !a.question_replies || (!m.question && m.reply_to && m.thread !== m.id))
          .map(m => a.question_replies ? {...m,question_id:m.question_id || m.thread} : m);
        return {messages:messages.slice(0,limit), next:messages.length > limit ? messages[limit-1].seq : null};
      }
      const item = pending.find((m) => m.id === a.message_id);
      if (a.kind === "read_messages") {
        assert.equal(a.inbox, "test");
        assert(a.message_ids.length > 1 && a.message_ids.length <= 64);
        for (const m of pending) if (a.message_ids.includes(m.id)) m.read = true;
        revision++;
      }
      if (a.kind === "handle") {
        item.needs_input = !a.handled;
        return {handled:a.handled, change:{inbox:"test", before:handling, after:++handling}};
      }
      if (a.kind === "read" || a.kind === "unread") {
        item.read = a.kind === "read";
        revision++;
      }
      if (a.kind === "reply") {
        replies.push(a);
        item.needs_input = false;
        item.resolution = "answered";
        const response = post(a.answers.choice ? "Yes" : "No");
        Object.assign(response, {thread:item.thread, reply_to:item.id, question_id:item.id, fields:[], user:true,
          question:false, needs_input:false, read:true, notify:false, submission:a.request_id});
        return {message_id:response.id};
      }
      return {};
    };
    await page.exposeFunction("mock", handle);
    await page.addInitScript(
      ({ mobile }) => {
        sessionStorage.setItem("gent-inbox", "stub");
        if (!mobile)
          window.gent = {
            ready: async () => {
              window.dispatchEvent(
                new CustomEvent("gent-message", { detail: { show: true, visible: true, tab: "dashboard" } }),
              );
            },
            send: async ({ ticket, request, op }) => {
              if (op === "human") {
                const result = await window.mock(request);
                window.dispatchEvent(
                  new CustomEvent("gent-message", { detail: { page: "inbox", ticket, result } }),
                );
              }
            },
          };
        const realTimer = window.setInterval;
        window.setInterval = (fn, n, ...a) => n === 2500
          ? realTimer(() => { if (!window.pauseInboxTimer) fn(...a); }, 100)
          : realTimer(fn, n, ...a);
      },
      { mobile },
    );
    page.on("pageerror", (e) => errors.push(e.message));
    await page.route("**/*", (route) => {
      const url = new URL(route.request().url());
      if (url.pathname === "/api")
        return route.fulfill({ json: { result: handle(route.request().postDataJSON()) } });
      if (url.pathname === "/alerts.js") return route.abort();
      const file = path.join(
        ui,
        url.pathname === "/" ? (mobile ? "inbox.html" : "index.html") : url.pathname.slice(1),
      );
      return fs.existsSync(file) ? route.fulfill({ path: file }) : route.abort();
    });
    if (!mobile) post("Ready before Inbox opens?").notify = false;
    await page.goto(base);
    if (!mobile) {
      // The first visit after starting on Dashboards must have the same
      // tag settings as the background snapshot before any foreground RPC.
      await page.waitForFunction(() => document.querySelector("#tab-inbox .badge")?.textContent === "1");
      const first = await page.evaluate(() => {
        document.getElementById("tab-inbox").click();
        return document.querySelector("#inbox").innerText;
      });
      assert.match(first,/Ready before Inbox opens\?/);
      assert.match(first,/#builder/);
      await page.locator('#refresh[aria-busy="false"]').waitFor();
      pending.length = 0;
      revision++;
      await page.evaluate(() => window.gentInbox.load());
      console.log("First visit to Inbox from Dashboards rendered the cached question and its hashtag");
    }
    await page.locator("#inbox h1").waitFor();
    const banner = page.locator(".ib-alert");
    const no = banner.getByRole("button", { name: "No", exact: true });
    const dismiss = async () => banner.getByText("Dismiss", { exact: true }).click();
    post("Ship now?");
    await no.click();
    await page.waitForTimeout(300);
    assert.equal(replies.length, 1);
    assert.equal(replies[0].answers.choice, false);
    assert.equal(await banner.count(), 0);
    post("Run later?");
    await no.waitFor();
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    assert.equal(await no.count(), 0);
    await dismiss();
    post("Long ".repeat(900));
    await banner.waitFor();
    assert.equal(await no.count(), 0);
    assert.ok((await banner.boundingBox()).height <= 260);
    await dismiss();
    const address = "https://fixture.example/review?state=" + "x".repeat(1800);
    const markdown = "Ready [Review settings](" + address + ") ||hidden||";
    const link = post(markdown);
    link.chat_tag = "builder";
    await banner.waitFor();
    assert.equal(await no.count(), 0);
    assert.equal(await banner.locator("strong").innerText(), "#builder · Release");
    assert.equal(await banner.locator("p").innerText(), "Ready Review settings [spoiler]");
    assert.ok((await banner.boundingBox()).height < 200);
    await dismiss();
    post("Dangerous form?", true);
    await banner.waitFor();
    assert.equal(await no.count(), 0);
    await dismiss();
    const stale = post("Changed elsewhere?");
    await no.waitFor();
    stale.needs_input = false;
    stale.resolution = "answered_in_chat";
    stale.notify = false;
    await no.click();
    await page.getByText("Answered in chat", { exact: true }).first().waitFor();
    assert.equal(replies.length, 1);
    await page.evaluate(() => {
      document.hasFocus = () => false;
      Object.defineProperty(Notification, "permission", {value:"granted"});
      navigator.serviceWorker.getRegistration = async () => ({
        active:true,
        showNotification: (title, options) => window.mock({notice:{title, ...options}}),
      });
    });
    const received = async (n) => {
      for (let i = 0; i < 60 && notifications.length < n; i++) await page.waitForTimeout(50);
      assert.equal(notifications.length,n);
      return notifications[n-1];
    };
    const ask = post("Build 5\n\t ready.");
    ask.fields[0].label = "Ship to Beta?";
    const alert = await received(1);
    assert.equal(alert.title, "Release · Needs input");
    assert.equal(alert.body, "Build 5 ready. · Ship to Beta?");
    assert.equal(alert.tag || alert.message_id, ask.id);
    if (mobile) assert.deepEqual(alert.data, {thread:ask.thread, id:ask.id});
    const quiet = post("Muted");
    quiet.notify = false;
    const answer = post("Results <ok> & done\u202e " + "🛠".repeat(300));
    Object.assign(answer, {fields:[],question:false,needs_input:false,reply_to:ask.id});
    const reply = await received(2);
    assert.equal(reply.title,"Release · Reply");
    assert.equal(Array.from(reply.body).length,200);
    assert.match(reply.body,/^Results <ok> & done 🛠+…$/u);
    const update = post("Done");
    Object.assign(update, {fields:[],question:false,needs_input:false});
    assert.equal((await received(3)).title,"Release · Update");
    const linked = post(markdown);
    Object.assign(linked, {fields:[], question:false, needs_input:false, chat_tag:"builder"});
    const compact = await received(4);
    assert.equal(compact.title, "#builder · Update");
    assert.equal(compact.body, "Ready Review settings [spoiler]");
    if (mobile) {
      await page.evaluate(() => localStorage.setItem("gent-inbox-previews","false"));
      post("Hidden");
      const hidden = await received(5);
      assert.equal(hidden.title, "Gent Inbox");
      assert.equal(hidden.body, "Open Gent to review a new message.");
    }
    await page.evaluate(() => { document.hasFocus = () => true; });
    if (!mobile) {
      const update = text => Object.assign(post(text), {fields:[], question:false, needs_input:false});
      await page.evaluate(() => {
        window.gentInbox.desktop.idle();
        return window.gentInbox.desktop.channel({chat:"builder"});
      });
      // Hold a stale revision response while hints arrive. No polling timer
      // can help the second arrival, and it must still refresh this room.
      await page.evaluate(() => {
        window.pauseInboxTimer = true;
        window.changed = () => window.dispatchEvent(new CustomEvent("gent-message",
          {detail:{page:"inbox",changed:true}}));
        const send = window.gent.send;
        window.gent.send = async packet => {
          if (packet.request?.action?.kind !== "revision") return send(packet);
          window.gent.send = send;
          const result = await window.mock(packet.request);
          window.releaseRevision = () => window.dispatchEvent(new CustomEvent("gent-message",
            {detail:{page:"inbox",ticket:packet.ticket,result}}));
        };
        window.changed();
      });
      await page.waitForFunction(() => !!window.releaseRevision);
      const live = update("Message while reading this room");
      const feed = page.locator("#inbox .feed");
      const sentAt = Date.now();
      await page.evaluate(() => {
        window.changed();
        window.changed();
        window.releaseRevision();
      });
      await feed.getByText(live.text).waitFor({timeout:1800});
      console.log("Desktop change to visible message with timer paused:", Date.now()-sentAt, "ms");
      await page.evaluate(() => { window.pauseInboxTimer = false; });
      await page.waitForTimeout(650);
      assert.equal(live.read, false);
      assert.equal(await feed.getByRole("checkbox", {name:"Read",exact:true}).count(),0);
      await page.mouse.move(530, 460);
      await page.waitForTimeout(650);
      assert.equal(live.read, true);
      assert.equal(ask.needs_input, true);
      assert.equal(await banner.count(), 0);
      await feed.evaluate(el => { el.scrollTop = 0; });
      await page.waitForTimeout(350);
      const away = update("Message beyond the viewport");
      await banner.getByText(away.text).waitFor();
      await page.waitForTimeout(500);
      assert.equal(away.read, false);
      await feed.evaluate(el => { el.scrollTop = el.scrollHeight; });
      await banner.waitFor({state:"detached"});
      await page.waitForTimeout(650);
      assert.equal(away.read, true);
      await page.evaluate(() => {
        document.hasFocus = () => false;
        window.dispatchEvent(new Event("blur"));
      });
      const background = update("Window in background");
      assert.equal((await received(5)).body, background.text);
      await page.waitForTimeout(400);
      assert.equal(background.read, false);
      await page.evaluate(() => {
        document.hasFocus = () => true;
        window.dispatchEvent(new Event("focus"));
      });
      await page.waitForTimeout(500);
      assert.equal(background.read, false);
      // A read receipt changes the dot in place. Neither a question nor
      // an ordinary update disappears or moves when read.
      const hover = Object.assign(post("Read me without answering"), {notify:false});
      await page.evaluate(() => window.gentInbox.desktop.home());
      assert.equal(await page.locator('#side-list [title="Unread"]').count(),0);
      assert.equal(await page.locator("#dock").getByRole("button",{name:"Unread",exact:true}).count(),0);
      const unreadRow = m => feed.locator('[data-id="' + m.id + '"]');
      const unreadCount = () => pending.filter(m => !m.user && !m.read).length;
      const count = page.locator('#side-list [aria-label="#all-messages"] .badge');
      const checkCount = () => count.filter({
        hasText:new RegExp("^" + unreadCount() + "$"),
      }).waitFor({state:"attached"});
      await checkCount();
      const initial = unreadCount();
      const beforeRead = await unreadRow(hover).elementHandle();
      await unreadRow(hover).locator(".post-text").hover();
      await unreadRow(hover).locator('.unread-dot[hidden][aria-busy="false"]').waitFor({state:"attached"});
      assert.equal(hover.read, true);
      assert.equal(hover.needs_input, true);
      assert(unreadCount() < initial);
      await checkCount();
      await page.evaluate(() => window.gentInbox.load());
      assert.equal(await beforeRead.evaluate(el => el.isConnected),true);
      await page.evaluate(() => window.gentInbox.desktop.idle());
      const other = Object.assign(update("Read this update"), {notify:false});
      await unreadRow(other).locator(".post-text").waitFor();
      // A refresh overlay can cover the center of the body while its
      // left edge is plainly visible and directly under the cursor.
      const body = unreadRow(other).locator(".post-text");
      await body.evaluate(el => {
        const rect = el.getBoundingClientRect();
        const cover = document.createElement("div");
        cover.id = "reading-test-cover";
        Object.assign(cover.style, {position:"fixed", zIndex:999, background:"black",
          left:rect.left + rect.width / 2 - 20 + "px", top:rect.top + "px",
          height:rect.height + "px", width:"40px"});
        document.body.append(cover);
      });
      await body.hover({position:{x:8,y:8}});
      await unreadRow(other).locator('.unread-dot[hidden][aria-busy="false"]').waitFor({state:"attached"});
      assert.equal(other.read, true);
      assert.equal(await unreadRow(other).count(),1);
      await page.locator("#reading-test-cover").evaluate(el => el.remove());
      await page.evaluate(() => window.gentInbox.desktop.channel({pending:true}));
      await unreadRow(hover).locator(".unread-dot[hidden]").waitFor({state:"attached"});
      const question = feed.locator('[data-id="' + ask.id + '"]');
      await question.locator(".post-text").scrollIntoViewIfNeeded();
      const total = await feed.locator(".post").count();
      await question.locator(".post-text").click();
      assert.equal(await page.locator(".thread-heading").count(),0);
      assert.equal(await feed.locator(".post").count(), total);
      await page.waitForTimeout(700);
      assert.equal(ask.read, true);
      assert.equal(await question.locator(".unread-dot").isVisible(), false);
      assert.equal((await question.locator(".message-flags").innerText()).includes("👀"),false);
      assert.equal(ask.needs_input, true);
      const handled = question.getByRole("checkbox", {name:"Handled",exact:true});
      assert.equal(await handled.isChecked(),false);
      await question.locator(".post-text").click({button:"right"});
      await page.getByRole("menuitem",{name:"Mark as unread",exact:true}).click();
      await page.mouse.move(500, 480);
      await page.waitForTimeout(700);
      assert.equal(ask.read, false);
      assert.equal(await question.locator(".unread-dot").isVisible(), true);
      assert.equal(await question.locator(".unread-dot").evaluate(node => {
        const rgb = getComputedStyle(node).backgroundColor.match(/\d+/g).map(Number);
        return rgb[2] > rgb[0] && rgb[2] > rgb[1];
      }), true);
      assert.equal(ask.needs_input, true);
      await handled.check();
      await question.locator('.completion[aria-busy="false"]').waitFor();
      assert.equal(ask.needs_input, false);
      assert.equal(ask.read, false);
      await handled.uncheck();
      await question.locator('.completion[aria-busy="false"]').waitFor();
      assert.equal(ask.needs_input, true);
      await question.locator(".attention").waitFor();
      assert.equal(await feed.locator(".post").count(),total);
      // Answer with other open requests still below Handled. The committed
      // row must replace the local send once, then survive a new visit.
      await question.locator(".inline-choices").getByText("Yes",{exact:true}).click();
      const saved = feed.locator(".post:not(.outgoing-row)").filter({
        has:page.locator(".post-text").getByText("Yes", {exact:true}),
      });
      await saved.waitFor();
      await page.evaluate(() => window.gentInbox.load());
      assert.equal(await feed.locator(".outgoing-row").count(), 0);
      assert.equal(await saved.evaluate(row => row === row.parentElement.lastElementChild), true);
      const savedId = await saved.getAttribute("data-id");
      await page.evaluate(() => window.gentInbox.desktop.channel({}));
      await page.evaluate(() => window.gentInbox.desktop.channel({pending:true}));
      await saved.waitFor();
      assert.equal(await saved.getAttribute("data-id"),savedId);
      assert.equal(await handled.isChecked(),true);
      assert.equal(await feed.locator(".post").count(),total + 1);
      assert.match(await saved.locator(".quote").innerText(), /Build 5/);
      console.log("Needs input retained the submitted answer across refresh and navigation");
      const legacy = update("Older #general reference and #all-messages");
      await question.getByText("Answered", {exact:true}).waitFor();
      await page.evaluate(() => window.gentInbox.desktop.channel({chat:"builder"}));
      for (const name of ["#general","#all-messages"]) {
        const row = feed.locator('[data-id="' + legacy.id + '"]');
        await row.getByRole("link", {name, exact:true}).click();
        await page.locator('#side-list [aria-label="#all-messages"][aria-current=true]').waitFor();
        assert.equal(await page.locator('#side-list [title="general"]').count(),0);
        assert.equal(await page.locator('#side-list [title="all-messages"]').count(),1);
      }
      const form = post("Review release options", true);
      form.notify = false;
      await page.evaluate(() => window.gentInbox.desktop.channel({chat:"builder"}));
      const draft = page.locator(".compose-bar textarea");
      await draft.fill("Unrelated room draft");
      await unreadRow(form).getByRole("button",{name:"Answer",exact:true}).click();
      await draft.fill("A reply\nwith multiple lines\nand a separate destination");
      await page.locator(".reply-form .primary").scrollIntoViewIfNeeded();
      assert.equal(await page.locator(".compose-area").evaluate(el => {
        const top = el.querySelector(".reply-context").getBoundingClientRect().top;
        const bottom = el.querySelector(".compose-bar").getBoundingClientRect().bottom;
        const area = el.getBoundingClientRect();
        return top >= area.top && bottom <= area.bottom;
      }),true);
      // A disappearing source must not reinterpret Enter as a room send.
      const sends = replies.length;
      pending.splice(pending.indexOf(form),1);
      revision++;
      await page.evaluate(() => window.gentInbox.load());
      await page.locator(".compose-area").getByText("Original message unavailable.").waitFor();
      assert.equal(await draft.count(),0);
      await page.keyboard.press("Enter");
      assert.equal(replies.length,sends);
      await page.getByRole("button",{name:"Cancel reply"}).click();
      assert.equal(await draft.inputValue(),"Unrelated room draft");
      await draft.fill("");
      await page.evaluate(() => window.gentInbox.desktop.channel({}));
    }
    await entry.test(page, mobile, post, () => revision++);
    if (mobile && await page.locator(".ib-back").isVisible()) await page.locator(".ib-back").click();
    pending.length = 0;
    limit = 20;
    await checkTimeline(page, mobile, post);
    assert.equal(replies.length,mobile ? 1 : 2);
    if (!mobile) {
      pending.length = 0;
      await checkAnswerOrder(page, post, pending, minute => {
        postedAt = new Date(2027, 0, 2, 12, minute).getTime() / 1000;
      });
      assert.equal(replies.length,4);
      pending.length = 0;
      await checkBackgroundQuestions(page, post);
    }
    assert.deepEqual(errors, []);
    console.log(
      mobile ? "Paired web" : "Desktop",
      "alerts passed with No, blur, truncation, grouped form and stale answer",
    );
    await page.close();
  }
}

try {
  await dashboardAppearance();
  await paired();
  await desktop();
  await alerts();
} finally {
  await browser.close();
}
