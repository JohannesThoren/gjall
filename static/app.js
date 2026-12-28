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

function button(label, alarm, action) {
  const b = el("button", "btn", label);
  b.onclick = () => act(alarm, action);
  return b;
}

function card(a, board) {
  const box = el("div", "card");
  const top = el("div", "row");
  top.append(
    el("span", `badge ${a.status === "critical" ? "badge-danger" : "badge-warn"}`, a.status),
    el("span", "meta", `${a.source} · ${a.ref} · ${age(a.opened_at, board.now)}`),
  );
  const buttons = el("div", "buttons");
  if (!a.acked_by) buttons.append(button("Acknowledge", a, "ack"));
  if (board.tickets && !a.ticket_sent_at) buttons.append(button("Create ticket", a, "ticket"));
  buttons.append(button("Close", a, "close"));
  box.append(top, el("div", "message", a.message));
  const taken = [a.acked_by && `Acknowledged by ${a.acked_by}`, a.ticket].filter(Boolean).join(" · ");
  if (taken) box.append(el("p", "meta", taken));
  box.append(buttons);
  return box;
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
    $("count").textContent = board.alarms.length;
    $("alarms").replaceChildren(
      ...(board.alarms.length ? board.alarms.map((a) => card(a, board)) : [el("p", "meta", "Nothing is open.")]),
    );
    $("history").replaceChildren(
      ...board.history.map((h) =>
        el("li", "", `${new Date(h.time).toLocaleString("sv-SE")}  ${h.source}  ${h.status}  ${h.message}`)),
    );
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
