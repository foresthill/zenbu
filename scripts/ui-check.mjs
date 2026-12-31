// Drives the real page in a browser against the real engine and a real folder.
// Only Tauri's bridge is replaced: `invoke` talks to `zenbu serve-stdio`.
//   node scripts/ui-check.mjs [screenshot-directory]
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const { chromium } = createRequire(import.meta.url)("playwright");
const repo = path.resolve(import.meta.dirname, "..");
const tmp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "zenbu-ui-")));
const root = path.join(tmp, "Users/hana");
const shots = process.argv[2];

const put = (p, size, date) => {
  const f = path.join(root, p);
  fs.mkdirSync(path.dirname(f), { recursive: true });
  fs.writeFileSync(f, "");
  fs.truncateSync(f, size);
  fs.utimesSync(f, new Date(date), new Date(date));
};
put("書類/2026/御見積書_ガイドライン改訂版.pdf", 2_340_000, "2026-12-20T10:12");
put("書類/2026/ガイドライン.docx".normalize("NFD"), 88_000, "2026-12-11T18:40");
put("書類/会議/がいどブック.pages", 512_000, "2026-11-02T09:05");
put("デスクトップ/ｶﾞｲﾄﾞ_旧.txt", 900, "2024-03-09T21:33");
put("Library/Caches/ガイド.cache", 10, "2026-12-28T00:00");
put("Projects/zenbu/README.md", 4_200, "2026-12-28T11:00");
put(`<img src=x onerror="window.pwned=1">.html`, 1, "2025-01-01T00:00");
for (let i = 0; i < 6000; i++) put(`写真/${2020 + (i % 6)}/IMG_${String(i).padStart(4, "0")}.jpg`, 3e6 + i, "2025-05-05T12:00");

const engine = spawn(path.join(repo, "target/release/zenbu"), ["serve-stdio", root], {
  env: { ...process.env, ZENBU_DATA_DIR: path.join(tmp, "data") },
  stdio: ["pipe", "pipe", "inherit"],
});
const waiting = [];
createInterface({ input: engine.stdout }).on("line", (l) => waiting.shift()(JSON.parse(l)));
const ask = (line) => new Promise((r) => (waiting.push(r), engine.stdin.write(line + "\n")));

const types = { html: "text/html", css: "text/css", js: "text/javascript" };
const server = http.createServer((q, s) => {
  const f = path.join(repo, "app/ui", q.url === "/" ? "index.html" : path.basename(q.url));
  if (!fs.existsSync(f)) return s.writeHead(404).end();
  const csp = JSON.parse(fs.readFileSync(path.join(repo, "app/src-tauri/tauri.conf.json"))).app.security.csp;
  s.writeHead(200, { "content-type": types[f.split(".").pop()], "content-security-policy": csp }).end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));

const browser = await chromium.launch();
let failed = false;
try {
  const page = await browser.newPage({ viewport: { width: 960, height: 620 }, deviceScaleFactor: 2 });
  const acts = [];
  const problems = [];
  page.on("pageerror", (e) => problems.push(String(e)));
  page.on("console", (m) => m.type() === "error" && !/404/.test(m.text()) && problems.push(m.text()));
  let access = true;
  let newer = null;
  let auto = false;
  await page.exposeFunction("bridge", (cmd, a) => {
    if (cmd === "search") return ask(JSON.stringify(a.request));
    if (cmd === "status") return ask("status");
    if (cmd === "access") return { allowed: access, hotkey: "Alt+Shift+Space" };
    if (cmd === "auto_update") return auto;
    if (cmd === "update_check") {
      acts.push([cmd]);
      if (newer instanceof Error) throw newer;
      return newer;
    }
    acts.push(cmd === "act" ? [a.action, a.path] : [cmd]);
  });
  await page.addInitScript(() => {
    window.__TAURI__ = { core: { invoke: (c, a) => window.bridge(c, a) } };
  });
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const count = (n) => page.waitForFunction((n) => document.getElementById("count").textContent.startsWith(`${n} 件`), n);
  const names = () => page.locator("#list .name").allTextContents();
  const step = async (what, f) => {
    await f();
    console.log(`ok  ${what}`);
  };

  await step("first run with permission: welcome, tips, search", async () => {
    await page.click("[data-go=next]");
    assert.equal(await page.textContent("#hotkey"), "⌥⇧Space");
    if (shots) await page.screenshot({ path: path.join(shots, "tips.png") });
    await page.click("[data-go=done]");
    await page.reload();
    await page.waitForTimeout(200);
    assert.equal(await page.locator("#guide[open]").count(), 0);
    assert.deepEqual(acts.splice(0), []);
  });
  await step("one spelling finds all spellings; Library comes last", async () => {
    await page.fill("#q", "ガイド");
    await count(5);
    assert.match((await names()).at(-1), /cache/);
    assert.equal(await page.locator("#list mark").count(), 5);
    if (shots) await page.screenshot({ path: path.join(shots, "light.png") });
  });
  await step("romaji", async () => {
    await page.fill("#q", "gaido ext:pdf");
    await count(1);
  });
  await step("keyboard: move, open, reveal, preview", async () => {
    await page.fill("#q", "ガイド");
    await count(5);
    const paths = await page.locator("#list .row").evaluateAll((r) => r.map((x) => x.title));
    for (const k of ["Enter", "ArrowDown", "Meta+Enter", "Meta+y"]) await page.keyboard.press(k);
    await page.waitForTimeout(100);
    assert.deepEqual(acts.splice(0), [["open", paths[0]], ["reveal", paths[1]], ["preview", paths[1]]]);
  });
  await step("Enter that confirms an IME conversion does not open a file", async () => {
    await page.evaluate(() =>
      document.getElementById("q").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 229, bubbles: true })),
    );
    await page.waitForTimeout(100);
    assert.deepEqual(acts, []);
  });
  await step("results follow the disk without typing", async () => {
    put("書類/ガイド追加.txt", 1, "2026-12-29T00:00");
    await count(6);
    fs.rmSync(path.join(root, "書類/ガイド追加.txt"));
    await count(5);
  });
  await step("a hostile file name stays text", async () => {
    await page.fill("#q", "onerror");
    await count(1);
    assert.equal(await page.locator("#list img").count(), 0);
    assert.equal(await page.evaluate(() => window.pwned), undefined);
  });
  await step("a mistyped filter explains itself", async () => {
    await page.fill("#q", "size:big");
    await page.waitForSelector("#q.bad");
    assert.match(await page.textContent("#count"), /サイズが正しくありません/);
  });
  await step("sort, and scroll through more than one page of results", async () => {
    await page.fill("#q", "IMG_");
    await count("6,000");
    await page.click("[data-sort=size]");
    await page.waitForFunction(() => document.querySelector("#list .name").textContent === "IMG_5999.jpg");
    for (let i = 0; i < 4; i++) {
      await page.evaluate(() => (document.getElementById("list").scrollTop = 1e9));
      await page.waitForTimeout(150);
    }
    assert.equal((await names()).at(-1), "IMG_0000.jpg");
    assert.ok((await page.locator("#list .row").count()) < 60);
    await page.click("[data-sort=size]");
    await page.click("[data-sort=size]");
  });
  await step("update: asked, up to date, offline, newer, put off, installed", async () => {
    const bar = () => page.textContent("#notice span");
    await page.evaluate(() => checkUpdate(true));
    assert.match(await bar(), /最新です/);
    newer = new Error("offline");
    await page.evaluate(() => checkUpdate(true));
    assert.match(await bar(), /offline/);
    newer = "9.9.9";
    await page.evaluate(() => checkUpdate(true));
    assert.match(await bar(), /9\.9\.9/);
    if (shots) await page.screenshot({ path: path.join(shots, "update.png") });
    await page.click("#notice .later");
    assert.ok(await page.locator("#notice").isHidden());
    assert.deepEqual(acts.splice(0), [["update_check"], ["update_check"], ["update_check"]]);
    await page.evaluate(() => checkUpdate(true));
    await page.click("#notice button:first-of-type");
    await page.waitForTimeout(100);
    assert.deepEqual(acts.splice(0), [["update_check"], ["update_install"]]);
    await page.evaluate(() => closeNotice());
  });
  await step("nothing is checked unasked until turned on, then once a day", async () => {
    await page.evaluate(() => (delete localStorage.updateChecked, autoUpdate()));
    assert.deepEqual(acts, []);
    auto = true;
    newer = null;
    for (let i = 0; i < 2; i++) await page.evaluate(() => autoUpdate());
    await page.waitForTimeout(100);
    assert.deepEqual(acts.splice(0), [["update_check"]]);
    assert.ok(await page.locator("#notice").isHidden());
    auto = false;
  });
  await step("no match, then Escape clears, then hides", async () => {
    await page.fill("#q", "zzzz");
    await count(0);
    assert.ok(await page.locator("#empty").isVisible());
    await page.keyboard.press("Escape");
    assert.equal(await page.inputValue("#q"), "");
    await page.keyboard.press("Escape");
    await page.waitForTimeout(50);
    assert.deepEqual(acts.splice(0), [["hide"]]);
  });
  await step("first run without permission: nothing is scanned until answered (dark, narrow)", async () => {
    access = false;
    await page.evaluate(() => localStorage.clear());
    await page.emulateMedia({ colorScheme: "dark" });
    await page.setViewportSize({ width: 620, height: 520 });
    await page.reload();
    await page.click("[data-go=next]");
    await page.keyboard.press("Escape");
    await page.waitForSelector("[data-page=permission]:not([hidden])");
    if (shots) await page.screenshot({ path: path.join(shots, "permission.png") });
    await page.click("[data-go=settings]");
    await page.waitForTimeout(100);
    assert.deepEqual(acts.splice(0).map((a) => a[0]), ["permission"]);
  });
  await step("choosing later searches the rest, says so, and remembers", async () => {
    await page.click("[data-go=later]");
    await page.click("[data-go=done]");
    await page.waitForTimeout(100);
    assert.deepEqual(acts.splice(0), [["start"]]);
    await page.reload();
    await page.waitForSelector("#notice:not([hidden])");
    assert.match(await page.textContent("#notice"), /除いて検索/);
    assert.equal(await page.locator("#guide[open]").count(), 0);
    assert.deepEqual(acts.splice(0), [["start"]]);
  });
  await step("granting permission is noticed by itself", async () => {
    await page.click("#notice button");
    access = true;
    await page.waitForSelector("[data-page=tips]:not([hidden])");
    assert.deepEqual(acts.splice(0), [["start"]]);
    assert.ok(await page.locator("#notice").isHidden());
  });
  assert.deepEqual(problems, []);
  console.log("UI check passed");
} catch (e) {
  console.error(e);
  failed = true;
} finally {
  await browser.close();
  server.close();
  engine.stdin.end();
  await new Promise((r) => engine.on("exit", r));
  fs.rmSync(tmp, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
