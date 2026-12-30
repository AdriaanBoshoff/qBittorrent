"use strict";
// Names come from other people, so they are only ever set as text.
const $ = (id) => document.getElementById(id);
const make = (tag, text, name) => {
  const e = document.createElement(tag);
  if (text !== undefined) e.textContent = text;
  if (name) e.className = name;
  return e;
};
const size = (n) => {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1000 && i < 4) { n /= 1000; i++; }
  return `${i > 1 && n < 100 ? n.toFixed(1) : Math.round(n)} ${units[i]}`;
};
const time = (s) => s < 60 ? `${s} s` : s < 3600 ? `${Math.round(s / 60)} min`
  : s < 86400 ? `${Math.floor(s / 3600)} h ${Math.floor(s % 3600 / 60)} min` : `${Math.floor(s / 86400)} days`;

async function ask(path, body) {
  const options = { headers: { "X-Teal": "1" } };
  if (body !== undefined) {
    options.method = "POST";
    const raw = body instanceof Blob || typeof body === "string";
    if (!raw) options.headers["Content-Type"] = "application/json";
    options.body = raw ? body : JSON.stringify(body);
  }
  let answer;
  try { answer = await fetch("api/" + path, options); }
  catch { throw new Error("Teal can't be reached. Is it still running?"); }
  const content = await answer.json().catch(() => ({}));
  if (answer.status === 401 && path !== "login") signIn();
  if (!answer.ok) throw new Error(content.error || "That did not work.");
  return content;
}

// The full interface is a program of its own. Phones get the simple page, unless asked otherwise.
const simple = $("simple");
simple.checked = innerWidth < 760;
async function startFull() {
  // It reloads the page when the sign-in has ended. Too often means that something is wrong.
  const starts = JSON.parse(sessionStorage.getItem("starts") || "[]").filter((t) => Date.now() - t < 20000);
  if (starts.length >= 4) {
    simple.checked = true;
    why = "The full interface could not stay open, so this is the simple page.";
    return false;
  }
  sessionStorage.setItem("starts", JSON.stringify([...starts, Date.now()]));
  $("sign-in").hidden = true;
  $("loading").hidden = false;
  try {
    const teal = await import("./teal.js");
    await teal.default({ module_or_path: "teal.wasm" });
    $("teal").hidden = false;
    await teal.start();
    $("loading").hidden = true;
    return true;
  } catch (e) {
    console.error(e);
    $("teal").hidden = true;
    $("loading").hidden = true;
    simple.checked = true;
    why = "This browser can't show the full interface, so this is the simple page.";
    return false;
  }
}

let open = null;      // the torrent whose details are shown
let files = [];
let timer = 0;
let why = "";
let admin = false;
let removing = null;
const rows = new Map();

function signIn() {
  clearTimeout(timer);
  $("panel").hidden = true;
  $("sign-in").hidden = false;
  document.querySelectorAll("dialog[open]").forEach((d) => d.close());
  rows.clear();
  $("torrents").replaceChildren();
  open = null;
}

async function refresh() {
  clearTimeout(timer);
  try {
    const s = await ask("state");
    if (s.lookup) problem($("find"), s.lookup.filter(Boolean).map((l) => l.replace(/\.$/, "")).join(". ") + ".");
    if ($("panel").hidden && !simple.checked && await startFull()) return;
    $("sign-in").hidden = true;
    $("panel").hidden = false;
    admin = s.admin;
    $("who").textContent = s.user;
    $("add-button").hidden = !admin;
    const sum = (key) => s.torrents.reduce((n, t) => n + t[key], 0);
    $("speed").textContent = s.online
      ? `${size(sum("down"))}/s down, ${size(sum("up"))}/s up` : "Teal is offline";
    $("notice").textContent = why;
    $("empty").hidden = s.torrents.length > 0;
    const seen = new Set();
    s.torrents.forEach((t, i) => {
      seen.add(t.id);
      const row = rows.get(t.id) || newRow(t.id);
      const at = $("torrents").children[i];
      if (at !== row.item) $("torrents").insertBefore(row.item, at || null);
      show(row, t);
    });
    for (const [id, row] of rows) if (!seen.has(id)) { row.item.remove(); rows.delete(id); }
    if (open && seen.has(open)) await showFiles();
  } catch (e) {
    if (!$("panel").hidden) $("notice").textContent = e.message;
    else if ($("sign-in").hidden) signIn();
  }
  if (!$("panel").hidden) timer = setTimeout(refresh, document.hidden ? 15000 : 2000);
}

function newRow(id) {
  const row = { item: make("li"), name: make("button", "", "name"), bar: make("progress"),
    facts: make("p", "", "facts"), more: make("div", undefined, "more"), torrent: null };
  row.bar.max = 1;
  row.name.type = "button";
  row.more.hidden = true;
  row.name.onclick = () => {
    const now = open === id ? null : id;
    for (const other of rows.values()) {
      other.more.hidden = true;
      other.name.setAttribute("aria-expanded", "false");
    }
    open = now;
    if (now) {
      buildMore(row);
      row.more.hidden = false;
      row.name.setAttribute("aria-expanded", "true");
      showFiles().catch(() => {});
    }
  };
  row.name.setAttribute("aria-expanded", "false");
  row.item.append(row.name, row.bar, row.facts, row.more);
  rows.set(id, row);
  return row;
}

function show(row, t) {
  row.torrent = t;
  row.name.textContent = t.name;
  row.bar.value = t.progress;
  row.bar.setAttribute("aria-label", `Progress of ${t.name}`);
  row.item.classList.toggle("still", !t.runs);
  const parts = [t.now, t.have < t.size ? `${size(t.have)} of ${size(t.size)}` : size(t.size)];
  if (t.down) parts.push(`${size(t.down)}/s down`);
  if (t.up) parts.push(`${size(t.up)}/s up`);
  if (t.left !== null) parts.push(`${time(t.left)} left`);
  parts.push(`ratio ${t.ratio.toFixed(2)}`);
  row.facts.textContent = parts.join(", ");
  if (row.pause) row.pause.textContent = t.runs ? "Pause" : "Resume";
  if (row.priority) row.priority.textContent = `Priority: ${t.priority.toLowerCase()}`;
}

function buildMore(row) {
  const id = row.torrent.id;
  row.files = make("ul", undefined, "files");
  row.more.replaceChildren(row.files);
  if (!admin) return;
  const act = (text, action) => {
    const b = make("button", text);
    b.onclick = async () => {
      b.disabled = true;
      try { await ask(`torrents/${id}/${typeof action === "function" ? action() : action}`, {}); await refresh(); }
      catch (e) { $("notice").textContent = e.message; }
      b.disabled = false;
    };
    return b;
  };
  const buttons = make("div", undefined, "buttons");
  row.pause = act(row.torrent.runs ? "Pause" : "Resume", () => row.torrent.runs ? "pause" : "resume");
  const next = { Normal: "high", High: "low", Low: "normal" };
  row.priority = act("", () => next[row.torrent.priority]);
  const remove = make("button", "Remove…");
  remove.onclick = () => {
    removing = id;
    $("remove-name").textContent = row.torrent.name;
    $("remove").querySelector("input").checked = false;
    $("remove-warning").textContent = "";
    $("remove").showModal();
  };
  buttons.append(row.pause, row.priority, act("Ask trackers again", "reannounce"), act("Check files", "recheck"), remove);
  row.more.prepend(buttons);
  show(row, row.torrent);
}

async function showFiles() {
  const id = open, row = rows.get(id);
  if (!row || !row.files) return;
  files = await ask(`torrents/${id}/files`);
  if (open !== id) return;
  const list = row.files;
  if (list.children.length !== files.length) {
    list.replaceChildren(...files.map((f) => {
      const item = fileItem(f.path, f.wanted, admin);
      const box = item.querySelector("input");
      box.onchange = async () => {
        try { await ask(`torrents/${id}/files`, { files: [f.id], on: box.checked }); }
        catch (e) { $("notice").textContent = e.message; }
        refresh();
      };
      return item;
    }));
  }
  files.forEach((f, i) => {
    const item = list.children[i], box = item.querySelector("input");
    if (document.activeElement !== box) box.checked = f.wanted;
    box.disabled = !admin || f.have >= f.size;
    const share = f.size ? Math.floor(f.have / f.size * 100) : 100;
    item.querySelector("small").textContent = f.wanted ? `${size(f.size)}, ${share}%` : `${size(f.size)}, skipped`;
  });
}

function fileItem(path, on, enabled) {
  const item = make("li"), label = make("label", undefined, "check"), box = make("input");
  box.type = "checkbox";
  box.checked = on;
  box.disabled = !enabled;
  const text = make("span", path.replaceAll("\\", " / "));
  text.append(make("small"));
  label.append(box, text);
  item.append(label);
  return item;
}

function problem(form, text) { form.querySelector(".problem").textContent = text; }

async function send(form, work) {
  const button = form.querySelector("button");
  problem(form, "");
  button.disabled = true;
  try { await work(); } catch (e) { problem(form, e.message); }
  button.disabled = false;
}

$("login").onsubmit = (event) => {
  event.preventDefault();
  const form = event.target;
  send(form, async () => {
    await ask("login", { name: form.elements.name.value, password: form.elements.password.value });
    form.reset();
    await refresh();
  });
};
$("logout").onclick = async () => { await ask("logout", {}).catch(() => {}); signIn(); };
$("add-button").onclick = () => {
  $("find").reset();
  problem($("find"), "");
  $("find").hidden = false;
  $("choose").hidden = true;
  $("add").showModal();
};
document.querySelectorAll(".close").forEach((b) => { b.onclick = () => b.closest("dialog").close(); });

$("find").onsubmit = (event) => {
  event.preventDefault();
  const form = event.target, file = form.elements.file.files[0], link = form.elements.magnet.value.trim();
  send(form, async () => {
    if (!file && !link.startsWith("magnet:")) throw new Error("Paste a magnet link or choose a torrent file.");
    if (!file) problem(form, "Asking others for the file list. This can take up to 3 minutes.");
    const found = await ask("review", file || link);
    problem(form, "");
    $("found").textContent = found.name;
    $("found-size").textContent = size(found.size);
    $("found-files").replaceChildren(...found.files.map((f) => {
      const item = fileItem(f.path, !f.risk, true), small = item.querySelector("small");
      item.querySelector("input").value = f.id;
      small.textContent = f.risk ? `${size(f.size)}, ${f.risk}` : size(f.size);
      if (f.risk) small.className = "risk";
      return item;
    }));
    problem($("choose"), "");
    form.hidden = true;
    $("choose").hidden = false;
  });
};
$("choose").onsubmit = (event) => {
  event.preventDefault();
  const chosen = [...$("found-files").querySelectorAll("input:checked")].map((b) => Number(b.value));
  send(event.target, async () => {
    if (!chosen.length) throw new Error("Choose at least one file to download.");
    await ask("add", chosen);
    $("add").close();
    await refresh();
  });
};
const removeForm = $("remove").querySelector("form");
removeForm.elements.files.onchange = (event) => {
  $("remove-warning").textContent = event.target.checked
    ? "The files are deleted permanently, not moved to the Recycle Bin." : "";
};
removeForm.onsubmit = async (event) => {
  event.preventDefault();
  try { await ask(`torrents/${removing}/${removeForm.elements.files.checked ? "delete" : "remove"}`, {}); }
  catch (e) { $("notice").textContent = e.message; }
  $("remove").close();
  refresh();
};
document.addEventListener("visibilitychange", () => { if (!document.hidden && !$("panel").hidden) refresh(); });
refresh();
