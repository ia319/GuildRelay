"use strict";
const el = id => document.getElementById(id);
const sheet = el("sheet");
let snapshot;
let refreshing = false;

function node(tag, text, className) {
  const child = document.createElement(tag);
  if (text != null) child.textContent = text;
  if (className) child.className = className;
  return child;
}

function notice(message) {
  const target = el(sheet.open ? "error" : "notice");
  target.textContent = message;
  target.hidden = !message;
}

function action(button, handler) {
  button.onclick = async event => {
    event.preventDefault();
    button.disabled = true;
    notice("");
    try {
      await handler();
    } catch (error) {
      notice(error.message);
    } finally {
      button.disabled = false;
    }
  };
  return button;
}

function button(label, handler, style) {
  const result = node("button", label, style);
  result.type = "button";
  return action(result, handler);
}

function show(title, ...children) {
  el("heading").textContent = title;
  el("body").replaceChildren(...children);
  el("error").hidden = true;
  if (!sheet.open) sheet.showModal();
  sheet.scrollTop = 0;
}

async function request(op, fields = {}) {
  const response = await bridge.send({ op, ...fields });
  if (response.status === "error" || (op !== "status" && response.status === "needs_user_action")) {
    throw new Error(response.reason || "Request failed. Refresh and try again.");
  }
  return response;
}

async function connect() {
  sheet.close();
  notice("Use the local credential window, then complete authorization in your browser.");
  const response = await request("connect");
  notice(response.status === "cancelled" ? "Connection cancelled." : "Connection updated. Monitoring is off.");
  await refresh();
}

function settings() {
  const active = snapshot.subscriptions.some(row => row.subscription.state === "listening");
  show("Connection", node("h3", snapshot.bot), node("p", snapshot.temporary ?
    "Session only. Closing this window clears this session’s data." :
    "Saved in Windows Credential Manager. Forgetting the connection keeps encrypted subscriptions on this PC."),
    node("p", active ? "Stop monitoring before changing the connection." :
    "You can revoke access separately in Discord under Authorized Apps."));
  if (active) return;
  el("body").append(button("Update connection", connect));
  const label = snapshot.temporary ? "Disconnect session" : "Forget connection";
  el("body").append(button(label, () => show(label,
    node("p", snapshot.temporary ? "Discard all session data?" : "Remove the saved Discord credentials from this PC?"),
    button(label, async () => {
      await request("forget");
      sheet.close();
      await refresh();
    }, "danger")), "danger"));
}

function render(rows) {
  el("list").replaceChildren();
  if (!rows.length) el("list").append(node("p", "No subscriptions yet.", "surface empty"));
  for (const { subscription: sub } of rows) {
    const row = node("article", null, "surface stack");
    row.append(node("h2", "#" + sub.spec.channel + " → " + sub.spec.conversation), node("span", sub.state, sub.state));
    if (sub.state === "listening") row.append(button("Stop", async () => {
      await request("stop", { id: sub.id, version: sub.version });
      await refresh();
    }, "danger"));
    el("list").append(row);
  }
}

async function refresh() {
  if (refreshing) return;
  refreshing = true;
  try {
    const data = await request("status");
    const ready = Boolean(data.subscriptions);
    el("setup").hidden = ready;
    el("privacy").hidden = ready;
    el("lifetime").hidden = !ready;
    el("overview").hidden = !ready;
    el("account").hidden = !ready;
    el("connection").dataset.state = ready ? data.connection : "offline";
    el("connection").textContent = ready ? data.bot + " · " + data.connection : "Disconnected";
    el("lifetime").textContent = ready ? "Closing this window stops listeners started here." : "";
    if (JSON.stringify(snapshot) !== JSON.stringify(data)) {
      snapshot = data;
      render(data.subscriptions || []);
    }
  } catch (error) {
    notice(error.message);
  } finally {
    refreshing = false;
  }
}

el("close").onclick = () => sheet.close();
action(el("account"), settings);
action(el("connect"), connect);
for (const help of document.querySelectorAll("[data-help]")) {
  action(help, () => request("help", { page: help.dataset.help }));
}
refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 4000);
