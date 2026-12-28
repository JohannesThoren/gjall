const $ = (id) => document.getElementById(id);

// textContent only: messages come from other systems.
function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function age(from, now) {
  const min = Math.max(0, Math.round((new Date(now) - new Date(from)) / 60000));
  if (min < 60) return `${min} min`;
  return min < 2880 ? `${Math.round(min / 60)} h` : `${Math.round(min / 1440)} d`;
}

async function act(alarm, action) {
  if (action === "close" && !confirm(`Close "${alarm.message}"?`)) return;
  const res = await fetch(`/api/alarms/${alarm.id}/${action}`, { method: "POST" });
  await load();
  if (!res.ok) $("error").textContent = `That did not work (${res.status}).`;
}

function button(label, alarm, action, className = "btn") {
  const b = el("button", className, label);
  b.onclick = () => act(alarm, action);
  return b;
}

// "ALARM web shop: not responding" is shown as "web shop" + "not responding":
// the colour already says how bad it is.
function split(message) {
  const text = message.replace(/^(ALARM|WARNING|OK) /, "");
  const at = text.indexOf(": ");
  return at > 0 ? [text.slice(0, at), text.slice(at + 2)] : ["", text];
}

// Alarms that are folded out, kept across reloads of the list.
const opened = new Set();
const HIDDEN = ["server_id", "reminder"];

function when(time) {
  return new Date(time).toLocaleString("sv-SE");
}

function details(a, board) {
  const box = el("div", "detail");
  const list = el("dl");
  const extra = Object.entries(a.details).filter(([key, value]) => value !== null && !HIDDEN.includes(key));
  const rows = [["ref", a.ref], ["source", a.source], ["opened", when(a.opened_at)], ...extra];
  for (const [key, value] of rows) {
    const shown = key === "time" ? when(value) : typeof value === "object" ? JSON.stringify(value) : String(value);
    list.append(el("dt", "", key === "time" ? "reported" : key), el("dd", "", shown));
  }
  const events = el("ul");
  board.history
    .filter((h) => h.source === a.source && h.ref === a.ref && new Date(h.time) >= new Date(a.opened_at))
    .forEach((h) => events.append(el("li", "", `${when(h.time)}  ${h.message}`)));
  box.append(list, events);
  return box;
}

function card(a, board) {
  const box = el("article", `card alarm ${a.status}${a.acked_by ? " taken" : ""}`);
  const [subject, detail] = split(a.message);
  const info = el("button", "info");
  info.type = "button";
  const title = el("span", "title");
  if (subject) title.append(el("strong", "", subject), " ");
  title.append(detail);
  const meta = el("span", "meta");
  meta.append(el("span", "severity", a.status), ` · ${age(a.opened_at, board.now)} · ${a.source}`);
  info.append(title, meta);
  const taken = [a.acked_by && `✓ ${a.acked_by}`, a.ticket].filter(Boolean).join(" · ");
  if (taken) info.append(el("span", "who", taken));
  const buttons = el("div", "buttons");
  if (!a.acked_by) buttons.append(button("Ack", a, "ack", "btn btn-primary"));
  if (board.tickets && !a.ticket_sent_at) buttons.append(button("Ticket", a, "ticket"));
  buttons.append(button("Close", a, "close", "btn quiet"));
  box.append(info, buttons);
  const toggle = (show) => {
    box.querySelector(".detail")?.remove();
    if (show) box.append(details(a, board));
    info.setAttribute("aria-expanded", show);
  };
  info.onclick = () => {
    const show = !opened.has(a.id);
    opened[show ? "add" : "delete"](a.id);
    toggle(show);
  };
  toggle(opened.has(a.id));
  return box;
}

function stat(label, value, className) {
  const box = el("div", `stat ${value ? className : "none"}`);
  box.append(el("strong", "", value), el("span", "", label));
  return box;
}

function row(h) {
  const li = el("li", h.status);
  const [subject, detail] = split(h.message.replace(/^(acknowledged|closed) by [^:]+: |^ticket.*? created: /, ""));
  const action = h.message.match(/^((acknowledged|closed) by [^:]+|ticket.*? created): /);
  const time = new Date(h.time).toLocaleTimeString("sv-SE", { hour: "2-digit", minute: "2-digit" });
  li.append(el("time", "", time), el("span", "", [subject, action ? action[1] : detail].filter(Boolean).join(" · ")));
  li.title = `${new Date(h.time).toLocaleString("sv-SE")} ${h.source} ${h.ref}: ${h.message}`;
  return li;
}

function show(signedIn) {
  $("login").hidden = signedIn;
  $("board").hidden = !signedIn;
  $("logout").hidden = !signedIn;
}

async function load() {
  try {
    const res = await fetch("/api/board", { cache: "no-store" });
    if (res.status === 401) return show(false);
    if (!res.ok) throw new Error(res.status);
    const board = await res.json();
    show(true);
    $("error").textContent = "";
    const open = board.alarms;
    const waiting = open.filter((x) => !x.acked_by);
    $("summary").replaceChildren(
      stat("critical", open.filter((x) => x.status === "critical").length, "critical"),
      stat("warning", open.filter((x) => x.status === "warning").length, "warning"),
      stat("unhandled", waiting.length, "waiting"),
    );
    // Unhandled first; the server already orders by severity and age.
    const ordered = [...waiting, ...open.filter((x) => x.acked_by)];
    $("alarms").replaceChildren(
      ...(open.length ? ordered.map((x) => card(x, board)) : [el("p", "card calm", "All quiet. Nothing is open.")]),
    );
    $("history").replaceChildren(...board.history.slice(0, 30).map(row));
  } catch {
    $("error").textContent = "Could not reach the server.";
  }
}

$("login").onsubmit = async (e) => {
  e.preventDefault();
  const body = JSON.stringify(Object.fromEntries(new FormData(e.target)));
  const res = await fetch("/api/login", { method: "POST", headers: { "Content-Type": "application/json" }, body });
  if (res.ok) {
    e.target.reset();
    await load();
  } else {
    $("error").textContent = res.status === 429 ? "Too many attempts, wait 15 minutes." : "Wrong name or password.";
  }
};
$("logout").onclick = async () => {
  await fetch("/api/logout", { method: "POST" });
  await load();
};

load();
setInterval(load, 10000);
