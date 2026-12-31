"use strict";
// File names are untrusted text: they reach the page through textContent only.

const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
const [input, list, space, empty] = ["q", "list", "space", "empty"].map($);
const guide = $("guide");
const ROW = 26;
const PAGE = 1000;

let hits = [];
let total = 0;
let selected = 0;
let limit = PAGE;
let sort = "relevance";
let descending = false;
let composing = false;
let revision = -1;
let scanning = true;
let running = false;
let again = null;
let limited = false;

// ---- Searching

/** While an IME is composing "みつもr", the trailing "r" is not yet part of the word. */
function queryText() {
  return composing ? input.value.replace(/([\u3040-\u30ff])[a-zａ-ｚ]+$/i, "$1") : input.value;
}

/** One search at a time; while it runs only the newest request is remembered. */
async function search(keep) {
  if (running) {
    again = { keep: keep && (again?.keep ?? true) };
    return;
  }
  running = true;
  if (!keep) limit = PAGE;
  try {
    const r = await invoke("search", { request: { query: queryText(), sort, descending, limit } });
    show(r, keep);
  } catch (e) {
    notice(String(e));
  } finally {
    running = false;
    if (again) {
      const { keep: k } = again;
      again = null;
      search(k);
    }
  }
}

function show(r, keep) {
  input.classList.toggle("bad", !!r.error);
  input.title = r.error ?? "";
  if (r.error) {
    $("count").textContent = r.error;
    return; // Keep the previous results while a filter is being typed.
  }
  const path = hits[selected]?.path;
  hits = r.hits;
  total = r.total;
  if (keep) {
    const i = hits.findIndex((h) => h.path === path);
    selected = i >= 0 ? i : Math.min(selected, Math.max(0, hits.length - 1));
  } else {
    selected = 0;
    list.scrollTop = 0;
  }
  space.style.height = `${hits.length * ROW}px`;
  empty.hidden = hits.length > 0;
  empty.textContent = scanning
    ? "索引を作成しています。初回は少し時間がかかります。"
    : "一致するファイルはありません。\n語を減らすか、ext: や size: などの条件を外してみてください。";
  const ms = (r.micros / 1000).toFixed(1);
  $("count").textContent = `${total.toLocaleString()} 件 · ${ms} ms`;
  draw();
}

// ---- Drawing: only the visible rows exist

function draw() {
  const first = Math.max(0, Math.floor(list.scrollTop / ROW) - 4);
  const last = Math.min(hits.length, first + Math.ceil(list.clientHeight / ROW) + 8);
  const rows = [];
  for (let i = first; i < last; i++) rows.push(row(hits[i], i));
  space.replaceChildren(...rows);
  if (last >= hits.length - 50 && hits.length === limit && hits.length < total && limit < 100000) {
    limit = Math.min(limit * 4, 100000);
    search(true);
  }
}

function cell(cls, text) {
  const e = document.createElement("span");
  e.className = cls;
  e.textContent = text;
  return e;
}

function row(h, i) {
  const e = document.createElement("div");
  e.className = h.dir ? "row dir" : "row";
  e.style.top = `${i * ROW}px`;
  e.dataset.i = i;
  e.setAttribute("role", "option");
  e.setAttribute("aria-selected", i === selected);
  e.title = h.path;

  const name = cell("name", "");
  let at = 0;
  for (const [a, b] of h.marks) {
    name.append(h.name.slice(at, a));
    const m = document.createElement("mark");
    m.textContent = h.name.slice(a, b);
    name.append(m);
    at = b;
  }
  name.append(h.name.slice(at));

  const path = cell("path", "");
  const bdi = document.createElement("bdi");
  bdi.textContent = h.path.slice(0, h.path.lastIndexOf("/")) || "/";
  path.append(bdi);
  e.append(name, path, cell("time", time(h.mtime)), cell("size", h.dir ? "" : size(h.size)));
  return e;
}

function time(s) {
  const d = new Date(s * 1000);
  const p = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}/${p(d.getMonth() + 1)}/${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function size(n) {
  if (n < 1000) return `${n} B`;
  let u = -1;
  do {
    n /= 1000;
    u++;
  } while (n >= 999.5 && u < 3);
  return `${n < 10 ? n.toFixed(1) : Math.round(n)} ${["KB", "MB", "GB", "TB"][u]}`;
}

function select(i) {
  if (!hits.length) return;
  selected = Math.max(0, Math.min(hits.length - 1, i));
  const top = selected * ROW;
  if (top < list.scrollTop) list.scrollTop = top;
  else if (top + ROW > list.scrollTop + list.clientHeight) list.scrollTop = top + ROW - list.clientHeight;
  draw();
}

// ---- Acting on a file

async function act(action) {
  const path = hits[selected]?.path;
  if (!path && action !== "settings" && action !== "permission") return;
  try {
    if (action === "copy") {
      await navigator.clipboard.writeText(path);
      $("count").textContent = "パスをコピーしました";
    } else {
      await invoke("act", { action, path: path ?? "" });
    }
  } catch (e) {
    notice(String(e));
  }
}

/** Without an action the bar only closes; with one, `later` adds a way to put it off. */
function notice(text, label = "閉じる", onclick = closeNotice, later = false) {
  const [span, button, put] = $("notice").children;
  span.textContent = text;
  button.textContent = label;
  button.hidden = !label;
  button.onclick = onclick;
  put.hidden = !later;
  put.onclick = closeNotice;
  $("notice").hidden = false;
}

/** That some places are left out must stay visible, so it comes back. */
function closeNotice() {
  $("notice").hidden = true;
  if (limited) limitedNotice();
}

// ---- Events

input.addEventListener("compositionstart", () => (composing = true));
input.addEventListener("compositionend", () => {
  composing = false;
  search(false);
});
input.addEventListener("input", () => search(false));

document.addEventListener("keydown", (e) => {
  // 229: WebKit reports the Enter that confirms an IME conversion this way.
  if (e.isComposing || e.keyCode === 229 || guide.open) return;
  const cmd = e.metaKey || e.ctrlKey;
  const page = Math.max(1, Math.floor(list.clientHeight / ROW) - 1);
  const onButton = e.target instanceof HTMLButtonElement;
  const run = {
    ArrowDown: () => select(selected + 1),
    ArrowUp: () => select(selected - 1),
    PageDown: () => select(selected + page),
    PageUp: () => select(selected - page),
    Enter: onButton ? null : () => act(cmd ? "reveal" : "open"),
    Escape: () => (input.value ? ((input.value = ""), search(false)) : invoke("hide")),
    y: cmd && (() => act("preview")),
    c: cmd && e.shiftKey && (() => act("copy")),
    f: cmd && (() => input.select()),
  }[e.key.length === 1 ? e.key.toLowerCase() : e.key];
  if (run) {
    e.preventDefault();
    run();
  }
});

list.addEventListener("scroll", draw, { passive: true });
new ResizeObserver(draw).observe(list);
list.addEventListener("mousedown", (e) => {
  const r = e.target.closest(".row");
  if (!r) return;
  e.preventDefault(); // Typing continues in the search box.
  select(Number(r.dataset.i));
  // Rows are redrawn on click, so count clicks here instead of using dblclick.
  if (e.button === 0 && e.detail === 2) act(e.metaKey ? "reveal" : "open");
});

$("head").addEventListener("click", (e) => {
  const s = e.target.dataset.sort;
  if (!s) return;
  // First click: natural direction. Second: reversed. Third: back to relevance.
  const natural = s === "size" || s === "modified";
  if (sort !== s) [sort, descending] = [s, natural];
  else if (descending === natural) descending = !natural;
  else [sort, descending] = ["relevance", false];
  for (const b of e.currentTarget.children) {
    b.classList.toggle("on", b.dataset.sort === sort);
    b.classList.toggle("desc", b.dataset.sort === sort && descending);
  }
  input.focus();
  search(false);
});

$("rescan").onclick = () => invoke("rescan");
$("settings").onclick = () => act("settings");
window.addEventListener("focus", () => {
  if (guide.open) return;
  input.focus();
  input.select();
});

// ---- Following the index

let shownError = null;
async function poll() {
  if (!document.hidden) {
    const s = await invoke("status");
    const was = scanning;
    scanning = s.scanning;
    if (s.revision !== revision || was !== scanning) {
      revision = s.revision;
      search(true);
    }
    $("rescan").textContent = scanning ? `スキャン中 ${s.scanned.toLocaleString()}` : "再スキャン";
    $("rescan").disabled = scanning;
    if (s.error && s.error !== shownError) notice((shownError = s.error));
  }
}
setInterval(() => poll().catch((e) => notice(String(e))), 500);
poll().catch((e) => notice(String(e)));
search(false);

// ---- Welcome guide. Nothing protected is read before it has been answered.

let waiting = null;

function openGuide(page) {
  for (const s of guide.querySelectorAll("section")) s.hidden = s.dataset.page !== page;
  if (!guide.open) guide.showModal();
  guide.querySelector("section:not([hidden]) .primary").focus();
  clearInterval(waiting);
  if (page === "permission") {
    localStorage.asked = "1";
    waiting = setInterval(async () => {
      if (guide.open && (await invoke("access")).allowed) {
        clearInterval(waiting);
        limited = false;
        closeNotice();
        await invoke("start");
        openGuide("tips");
      }
    }, 1000);
  }
}

/** Search without the protected places, and keep saying so. */
async function startLimited() {
  await invoke("start");
  limited = true;
  limitedNotice();
}

function limitedNotice() {
  notice("書類・デスクトップ・写真などを除いて検索しています。", "すべて検索する", () => openGuide("permission"));
}

const go = {
  next: async () => openGuide((await invoke("access")).allowed ? "tips" : "permission"),
  settings: () => act("permission"),
  later: async () => {
    localStorage.limited = "1";
    openGuide("tips");
    await startLimited();
  },
  done: () => {
    localStorage.welcomed = "1";
    guide.close();
    input.focus();
  },
};
guide.addEventListener("click", (e) => {
  const step = go[e.target.dataset.go];
  if (step) Promise.resolve(step()).catch((err) => notice(String(err)));
});
guide.addEventListener("cancel", (e) => {
  // Escape leaves the tips; the permission question needs an answer.
  e.preventDefault();
  if (!guide.querySelector("[data-page=tips]").hidden) go.done();
});
$("help").onclick = () => guide.open || openGuide("tips");

async function begin() {
  const { allowed, hotkey } = await invoke("access");
  const symbols = { Alt: "⌥", Option: "⌥", Shift: "⇧", Control: "⌃", Ctrl: "⌃", Command: "⌘", Cmd: "⌘", Super: "⌘" };
  $("hotkey").textContent = hotkey.split("+").map((k) => symbols[k] ?? k).join("");
  if (allowed) {
    if (!localStorage.welcomed) openGuide(localStorage.asked ? "tips" : "welcome");
  } else if (localStorage.limited) {
    await startLimited();
    if (!localStorage.welcomed) openGuide("tips");
  } else {
    openGuide(localStorage.asked ? "permission" : "welcome");
  }
}
begin().catch((e) => notice(String(e)));

// ---- Software update. The menu calls checkUpdate(true); the page itself never goes online.

const DAY = 24 * 60 * 60 * 1000;
let updating = false;

async function checkUpdate(asked) {
  if (updating) return;
  updating = true;
  try {
    if (asked) notice("アップデートを確認しています…", "");
    const version = await invoke("update_check");
    localStorage.updateChecked = Date.now();
    if (version) notice(`新しいZenbu ${version} があります。`, "更新して開き直す", installUpdate, true);
    else if (asked) notice("お使いのZenbuは最新です。");
  } catch (e) {
    if (asked) notice(String(e)); // An unasked check fails quietly and tries again later.
  } finally {
    updating = false;
  }
}

async function installUpdate() {
  if (updating) return;
  updating = true;
  notice("更新しています。終わると自動で開き直します…", "");
  try {
    await invoke("update_install");
  } catch (e) {
    notice(String(e));
  } finally {
    updating = false;
  }
}

async function autoUpdate() {
  if (guide.open || Date.now() - (localStorage.updateChecked ?? 0) < DAY) return;
  if (await invoke("auto_update")) checkUpdate(false);
}
setTimeout(() => autoUpdate().catch(() => {}), 5000);
setInterval(() => autoUpdate().catch(() => {}), 60 * 60 * 1000);
