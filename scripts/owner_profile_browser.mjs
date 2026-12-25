import assert from "node:assert/strict";
import path from "node:path";

export async function ownerProfile(page) {
  const card = page.locator("#owner-profile");
  const own = page.locator(".feed .avatar.own").first();
  const tab = name => page.locator("#tab-" + name).click();
  const username = card.getByLabel("Username");
  const label = card.getByLabel("Display name");
  const save = () => card.getByText("Save profile").click();
  const tone = await own.getAttribute("data-tone");
  assert.equal(await own.textContent(),"T");
  await tab("settings");
  await username.fill("builder-37");
  await label.fill("Alex");
  assert.equal(await card.locator(".avatar").textContent(),"B");
  // Synthetic pixel data from a tiny two-tone image.
  const png = await page.evaluate(() => {
    const canvas = document.createElement("canvas");
    canvas.width = 12;
    canvas.height = 6;
    const ctx = canvas.getContext("2d");
    ctx.fillStyle = "red";
    ctx.fillRect(0,0,12,6);
    ctx.fillStyle = "blue";
    ctx.fillRect(3,0,6,6);
    return canvas.toDataURL().split(",")[1];
  });
  const file = card.locator("input[type=file]");
  await file.setInputFiles({name:"temporary-name.png",mimeType:"image/png",buffer:Buffer.from(png,"base64")});
  await card.locator(".avatar img").waitFor();
  await save();
  await card.getByText("Profile saved").waitFor();
  const profile = await page.evaluate(() => window.fixtureOwner.profile);
  const bytes = Buffer.from(profile.avatar,"base64");
  assert.equal(bytes.length,128*128*4);
  assert.deepEqual([...bytes.subarray(256,260)],[0,0,255,255]);
  assert.equal(JSON.stringify(profile).includes("temporary-name"),false);
  await tab("inbox");
  await own.locator("img").waitFor();
  assert.equal(await page.locator(".feed .owner-name").first().innerText(),"Alex");
  assert.equal(await own.getAttribute("data-tone"),tone);
  await tab("settings");
  await card.getByText("Remove photo").click();
  await save();
  await card.getByText("Profile saved").waitFor();
  assert.equal(await own.textContent(),"B");
  assert.equal(await page.evaluate(() => window.fixtureOwner.profile.avatar),null);
  if (process.env.INBOX_SCREENSHOTS)
    await card.screenshot({path:path.join(process.env.INBOX_SCREENSHOTS,"owner-profile.png")});
  await label.fill("Unsent draft");
  await page.evaluate(() => {
    window.fixtureOwner.version = "other-node";
    window.fixtureOwner.profile.display_name = "From another device";
  });
  await card.getByText(/Profile changed/).waitFor();
  assert.equal(await label.inputValue(),"Unsent draft");
  await card.getByRole("button",{name:"Cancel",exact:true}).click();
  assert.equal(await label.inputValue(),"From another device");
  assert.equal(await card.evaluate(el => el.scrollWidth <= el.clientWidth),true);
  console.log("Account profile, image crop, remove, draft conflict and synced message headers passed");
}
