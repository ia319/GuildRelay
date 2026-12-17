"use strict";
const el = id => document.getElementById(id);
const sheet = el("sheet");
let snapshot;
let refreshing = false;
let refreshError;
let presentation = 0;
const defaultHint = el("setupHint").textContent;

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
  presentation++;
  el("heading").textContent = title;
  el("body").replaceChildren(...children);
  el("error").hidden = true;
  if (!sheet.open) sheet.showModal();
  el("close").focus({preventScroll:true});
  sheet.scrollTop = 0;
}

async function request(op, fields = {}) {
  const response = await bridge.send({ op, ...fields });
  if (bridge.global && ["sidebar_not_open", "sidebar_unavailable", "missing_host_identity"].includes(response.reason)) {
    throw new Error("Reopen GuildRelay from the Codex sidebar to reconnect this view.");
  }
  if (!bridge.local && (response.status === "cancelled" || response.status === "expired")) {
    throw new Error("Approval " + response.status + ". No changes made.");
  }
  if (response.reason === "host_approval_unavailable") {
    throw new Error("This host cannot show approval forms. Use a form-capable session or open GuildRelay locally.");
  }
  if (response.status === "error" || response.status === "partial" || (op !== "status" && response.status === "needs_user_action")) {
    if (response.results) {
      const errors = response.results.filter(item => item.status === "error");
      if (errors.length) {
        const first = errors[0];
        const sub = snapshot?.subscriptions?.find(row => row.subscription.id === first.id)?.subscription;
        const source = sub ? "#" + (sub.source_name || sub.spec.channel) + " → " + sub.spec.conversation : first.id;
        throw new Error(errors.length + " of " + response.results.length + " failed. " + source + " · " + first.reason);
      }
    }
    throw new Error(response.next_action || response.reason || "Request failed. Refresh and try again.");
  }
  return response;
}

async function connect() {
  sheet.close();
  if (!bridge.local) {
    const result = await request("open_local");
    notice(result.window === "already_open" ? "Check the existing local window." : "Continue in the local window.");
    return;
  }
  notice("Use the local credential window, then complete authorization in your browser.");
  const response = await request("connect");
  notice(response.status === "cancelled" ? "Connection cancelled." : "Connection updated. Monitoring is off.");
  await refresh();
}

async function chooseBot() {
  const generation = presentation;
  const wasOpen = sheet.open;
  const { profiles } = bridge.global ? await request("manage", {action:"profiles"}) : await request("profiles");
  if (presentation !== generation || sheet.open !== wasOpen) return;
  const choices = profiles.map(profile => button(profile.name + " · " + profile.id +
    (profile.id === snapshot?.bot_id ? " (current)" : ""), async () => {
    if (bridge.global) await request("manage", {action:"select_bot", bot_id:profile.id});
    else await request("select_bot", {bot_id:profile.id});
    selected = undefined;
    sheet.close();
    await refresh();
  }));
  show("Choose a saved bot", node("p", bridge.global ? "This choice applies only to this sidebar view." :
    "This choice applies only to this window."), ...(choices.length ? choices : [node("p","No saved bots found.")]));
}

function settings() {
  const active = snapshot.subscriptions.some(row => row.subscription.state === "listening");
  const owned = snapshot.subscriptions.some(row => row.owned_here && row.subscription.state === "listening");
  show("Connection", node("h3", snapshot.bot), node("p", snapshot.temporary ?
    "Session only. Closing this window clears this session’s data." :
    "Saved in your system credential store. Forgetting the connection keeps encrypted subscriptions on this computer."),
    node("p", active ? "Stop monitoring before changing the connection." :
    "You can revoke access separately in Discord under Authorized Apps."));
  if (!owned && !snapshot.temporary) {
    el("body").append(button("Choose a saved bot", chooseBot), button(active ? "Add a bot" : "Add or update a bot", connect));
  }
  if (active) return;
  const label = snapshot.temporary ? "Disconnect session" : "Forget connection";
  el("body").append(button(label, () => confirmChange(label,
    snapshot.temporary ? "Discard all session data?" : "Forget " + snapshot.bot + " (" + snapshot.bot_id +
      ") on this computer? Encrypted subscriptions stay here. You can revoke authorization in Discord separately.",
    async () => {
      await request("forget");
      sheet.close();
      await refresh();
    }), "danger"));
}

const modes = { batch: "Batch", immediate: "Immediate", on_demand: "On demand" };
let selected;

function reference(sub) {
  return { id: sub.id, version: sub.version };
}

async function change(op, sub, fields) {
  const ref = reference(sub);
  if (bridge.global && ["start","stop","pause","resume"].includes(op)) {
    await request("manage", {action:"control", operation:op, items:[ref]});
  } else if (!bridge.local && ["unsubscribe","clear","resolve","recover"].includes(op)) {
    const action = op === "resolve" ? (fields?.receipt ? "confirm" : "retry") :
      op === "unsubscribe" ? "remove" : op;
    await request("manage", {action, ...ref});
  } else {
    await request(op, { ...ref, ...fields });
  }
  sheet.close();
  await refresh();
}

function routeSummary(sub) {
  const {spec} = sub;
  const route = node("div", null, "route");
  route.append(node("h3", "#" + (sub.source_name || spec.channel)),
    node("small", "Server " + spec.guild + " · Channel " + spec.channel +
      (spec.selection?.message ? " · Message " + spec.selection.message : "")),
    node("div", "To " + spec.conversation, "address"));
  return route;
}

function confirmChange(title, description, handler, context) {
  const actions = node("div", null, "actions");
  const cancel = button("Cancel", () => sheet.close());
  actions.append(cancel, button(title, handler, "danger"));
  show(title, ...(context ? [context] : []), node("p", description), actions);
  cancel.focus();
}

async function inspect(sub, history) {
  const generation = ++presentation;
  const data = history
    ? await request("history", {id: sub.id, query: {limit: 20}})
    : await request("read", {id: sub.id});
  if (generation !== presentation) return;
  const content = history ? data : data.batch;
  show(history ? "Recent history" : "Pending batch", routeSummary(sub),
    node("small", "Untrusted Discord data · " + (history ? "History does not mark pending messages read." :
      "Saved inboxes have no automatic expiry.")), messageList(content));
  if (!history && data.receipt) {
    el("body").append(button("Mark this batch read", () => confirmChange("Mark this batch read",
      "Mark " + content.events.length + " updates as read? They will no longer be queued for automatic delivery.",
      () => change("ack", sub, {receipt:data.receipt}), routeSummary(sub)), "primary"));
  }
}

function collect(sub) {
  const form = node("form");
  const minutes = field(form, "Minutes (1–1440)", 60);
  minutes.max = 1440;
  const cap = sub.spec.config.delivery.max_pending_messages;
  const limit = field(form, "Maximum retained records (up to " + cap + ")", Math.min(cap, 500));
  limit.max = cap;
  const start = button("Collect without delivery", async () => {
    if (form.reportValidity()) await change("collect", sub, {
      minutes: Number(minutes.value), max_records: Number(limit.value)
    });
  }, "primary");
  form.append(start);
  form.onsubmit = event => { event.preventDefault(); start.click(); };
  show("Collect without delivery", routeSummary(sub),
    node("p", "This window will own collection even if the agent closes. No model calls or automatic file downloads. Close this window or press Stop to end collection."),
    node("p", "Existing records count toward the limit. Review pending messages before restarting delivery to " + sub.spec.conversation + "."), form);
}

function deliveryConsent(mode) {
  return mode === "on_demand"
    ? "Read on request. Messages stay local until requested."
    : "Allow GuildRelay to wake this conversation and send Discord updates, including corrections during a turn. Verify that the destination is read-only, has networking disabled and uses restricted tools. Desktop tools cannot check these settings.";
}

function subscriptionDetails({subscription: sub, pending, listener}) {
  const {spec} = sub;
  const delivery = spec.config.delivery;
  const header = node("div", null, "detail-header");
  header.append(node("h3", "#" + (sub.source_name || spec.channel)),
    node("strong", sub.collection ? "Collecting only" : sub.state, sub.state));
  const fields = node("dl", null, "detail-fields");
  for (const [label, value] of [
    ["Server ID", spec.guild], ["Channel ID", spec.channel], ["Message ID", spec.selection?.message],
    ["Destination", spec.conversation],
    ["Delivery", sub.collection ? "Suspended" : delivery.mode === "batch"
      ? "Batch · every " + delivery.interval_seconds + "s" : modes[delivery.mode]],
    ["Pending", pending], ["Listener", listener?.replaceAll("_", " ")],
    ["Last delivery", sub.last_delivery ? new Date(sub.last_delivery).toLocaleString() : "None"],
    ["Subscription ID", sub.id]
  ]) {
    if (value != null) fields.append(node("dt", label), node("dd", value));
  }
  show("Subscription details", header, fields);
  if (sub.state === "paused" || sub.state === "listening") {
    el("body").append(node("p", "Stop monitoring before editing this subscription."));
  }
}

function deliveryPanel(row) {
  const { subscription: sub, pending, owned_here, pending_range, host, listener } = row;
  const panel = node("section", null, "delivery stack");
  panel.id = "delivery";
  panel.setAttribute("aria-labelledby", "source-title");
  const delivery = sub.spec.config.delivery;
  const mode = delivery.mode === "batch" ? "Every " + delivery.interval_seconds + "s" : modes[delivery.mode];
  const header = node("div", null, "panel-title");
  const title = node("h2", "#" + (sub.source_name || sub.spec.channel));
  title.id = "source-title";
  const details = button("Details", () => subscriptionDetails(row), "link");
  details.setAttribute("aria-haspopup", "dialog");
  header.append(title, details);
  panel.append(header, node("div", "To " + sub.spec.conversation, "address"),
    node("small", "Server " + sub.spec.guild +
      (sub.spec.selection?.message ? " · Message " + sub.spec.selection.message : "")));
  const stats = node("div", null, "delivery-stats");
  stats.append(node("strong", sub.collection ? "Collecting only" : sub.state, sub.state),
    node("span", sub.collection ? "Delivery suspended" : mode), node("span", pending + " pending"));
  panel.append(stats);
  const controls = node("div", null, "actions");
  const active = sub.state === "listening";
  if (host !== null && !sub.collection && !sub.in_flight && (active || !(pending && sub.reason))) {
    const op = active ? "pause" : sub.state === "paused" ? "resume" : "start";
    const label = active ? "Pause" : op === "start" ? "Start" : "Resume";
    controls.append(button(label, () => {
      if (!bridge.global || active) return change(op, sub);
      show(label + " monitoring", routeSummary(sub), node("p", pending + " pending · " + mode),
        node("p", deliveryConsent(delivery.mode)), button(label, () => change(op, sub), "primary"));
    }, active ? "" : "primary"));
  }
  if (sub.state !== "stopped") controls.append(button("Stop", () => {
    if (!pending) return change("stop", sub);
    confirmChange("Stop", "Stop monitoring and keep " + pending +
      " pending updates? Verify or clear them before restarting.", () => change("stop", sub), routeSummary(sub));
  }));
  if (controls.childElementCount) panel.append(controls);
  if (sub.reason && sub.reason !== "stopped") panel.append(node("p", sub.reason === "backlog_full" ?
    "The inbox is full. Monitoring has stopped. Review retained messages before restarting." :
    sub.reason.replaceAll("_", " "), "blocked"));
  if (row.capacity_warning) panel.append(node("p", "Inbox nearly full · " + pending + " pending", "blocked"));
  if (listener && listener !== "inactive") panel.append(node("small", "Listener · " + listener.replaceAll("_", " ")));
  if (sub.collection) {
    panel.append(node("p", "Stops at " + new Date(sub.collection.until).toLocaleString()
      + " or " + sub.collection.max_records + " records. No automatic delivery."));
  }
  if (delivery.mode === "on_demand") panel.append(node("p", "No automatic delivery to this conversation."));
  if (sub.owner) panel.append(node("small", owned_here ?
    (bridge.local ? "Owned by this window" : "Owned by this agent") : "Owned by another session"));
  if (sub.last_delivery) panel.append(node("small", "Last delivery · " + new Date(sub.last_delivery).toLocaleString()));
  if (sub.gap) panel.append(node("p", "Some updates may be missing. Check channel history.", "blocked"));
  if (host === null) panel.append(node("p", "Unsupported destination. Review retained data locally or create a new binding.", "blocked"));
  if ((!bridge.global && sub.state === "listening" && !sub.collection) ||
      (bridge.local && host === null && sub.state === "stopped" && !sub.reason && delivery.mode === "on_demand")) {
    panel.append(button("Read pending", () => inspect(sub, false)));
  }
  if (sub.spec.selection?.allow_history && !sub.collection) {
    panel.append(button("View history", () => inspect(sub, true)));
  }
  panel.append(button("View settings", async () => {
    const generation = ++presentation;
    const spec = bridge.global ? (await request("manage", {action:"details", ...reference(sub)})).spec : sub.spec;
    if (generation !== presentation) return;
    show("Approved settings", routeSummary(sub));
    if (bridge.local || bridge.global) {
      el("body").append(button("New from these settings", () => edit(undefined, spec)));
    }
    el("body").append(settingsSummary(spec));
  }));
  if (!bridge.local) panel.append(button("Check delivery", async () => {
    const generation = ++presentation;
    const report = await request("manage", {action:"diagnose", ...reference(sub)});
    if (generation !== presentation) return;
    const next = {
      idle:"Ready for a new turn.", eligible_turn:"Available for updates in the running turn.",
      busy:"Busy with another turn. Wait for it to finish.",
      blocked:"Blocked. Check the conversation for an approval or input request.",
      target_unavailable:"Unavailable. Check that the destination still exists in the desktop app.",
      not_required:"No automatic delivery for this subscription."
    };
    show("Delivery check", routeSummary(sub), node("p", "Listener · " + report.listener.replaceAll("_"," ")),
      node("p", "Destination · " + (next[report.target] || report.target.replaceAll("_"," "))),
      node("p", report.source.visible ? "Discord access verified." : "Check Discord access. " + report.source.reason),
      node("p", report.last_intake ? "Last local event · " + report.last_intake.replaceAll("_"," ") :
        "This session has no recent event information. Another session may own the listener."));
  }));
  if (bridge.local && host !== null && !sub.collection && !sub.in_flight && (sub.state === "listening" || (sub.state === "stopped" && !pending))) {
    panel.append(button("Timed collection", () => collect(sub)));
  }
  if ((active || sub.state === "paused") && !sub.in_flight) {
    panel.append(node("small", "Stop monitoring to edit settings. Pausing keeps the current settings locked."));
  }
  if (active) return panel;
  if (sub.in_flight) {
    const receipt = sub.in_flight.id;
    panel.append(node("p", "Delivery is uncertain. Match this delivery ID in the destination before confirming."),
      node("code", receipt),
      button("Confirm delivered", () => confirmChange("Confirm delivered",
        "Mark delivery " + receipt + " as received? These updates will not be retried.",
        () => change("resolve", sub, {receipt: sub.in_flight}), routeSummary(sub))),
      button("Keep pending", () => confirmChange("Keep pending", "Retry delivery " + receipt +
        " on restart? This may duplicate an earlier delivery.",
        () => change("resolve", sub), routeSummary(sub))));
    return panel;
  }
  if (pending && sub.reason) {
    panel.append(button("Verify retained messages", () => {
      const range = pending_range ? pending_range.map(value => new Date(value).toLocaleString()).join(" – ") : "";
      show("Verify retained messages", node("h3", "#" + (sub.source_name || sub.spec.channel) + " → " + sub.spec.conversation),
        node("p", pending + " pending" + (range ? " · " + range : "")),
        node("p", "Check access and compare retained messages with Discord. Monitoring stays stopped until you start it."),
        button("Verify and allow restart", () => change("recover", sub), "primary"));
    }));
  }
  if (host !== null && sub.state === "stopped") panel.append(button("Edit subscription", async () => {
    const generation = ++presentation;
    const spec = bridge.global ? (await request("manage", {action:"details", ...reference(sub)})).spec : sub.spec;
    if (generation !== presentation) return;
    edit({...sub, spec});
  }));
  const danger = node("div", null, "data-actions");
  const impact = "Permanently delete the local inbox, including " + pending +
    " pending updates. Copies in the destination stay there. ";
  danger.append(button("Clear local data", () => confirmChange("Clear local data",
    impact + "Keep this subscription?", () => change("clear", sub), routeSummary(sub)), "link"),
    button("Remove subscription", () => confirmChange("Remove subscription",
      impact + "Remove this subscription too? A broader channel subscription may cover this source again.",
      () => change("unsubscribe", sub), routeSummary(sub)), "link danger"));
  panel.append(danger);
  return panel;
}

const compact = matchMedia("(max-width: 720px)");

function render(rows) {
  const list = el("list");
  const controls = document.createDocumentFragment();
  controls.append(button("New subscription", () => edit(), "primary"));
  const running = rows.filter(row => row.subscription.state !== "stopped");
  if ((bridge.global || bridge.local) && running.length) {
    controls.append(button("Stop all", () => {
      const targets = node("div", null, "stop-targets stack");
      for (const {subscription} of running) targets.append(routeSummary(subscription));
      confirmChange("Stop all", "Stop monitoring for " + running.length +
        (running.length === 1 ? " subscription" : " subscriptions") + " using " + snapshot.bot +
        "? Pending work stays local and may require verification before restart.", async () => {
        try {
          const items = running.map(row => reference(row.subscription));
          if (bridge.global) await request("manage", {action:"control", operation:"stop", items});
          else await request("stop_all", {items});
        } finally {
          sheet.close();
          await refresh();
        }
      }, targets);
    }));
  }
  if (!rows.length) {
    selected = undefined;
    const empty = node("div", null, "empty");
    empty.append(node("h2", "No subscriptions yet"), node("p", "Choose New subscription to connect a Discord channel to " +
      (bridge.local || bridge.global ? "a conversation." : "this conversation.")));
    list.replaceChildren(empty);
    el("controls").replaceChildren(controls);
    return;
  }

  const previous = list.querySelector(".subscriptions");
  const current = rows.find(row => row.subscription.id === selected) || rows[0];
  const items = node("div", null, "subscriptions");
  items.setAttribute("role", "group");
  items.setAttribute("aria-label", "Subscriptions");
  const panel = deliveryPanel(current);
  const focused = document.activeElement;
  const focusId = focused?.closest(".choice")?.dataset.id;
  const previousTop = previous?.scrollTop || 0;
  let restore;
  for (const row of rows) {
    const {subscription: sub, pending} = row;
    const {spec} = sub;
    const article = node("article", null, row === current ? "chosen" : "");
    const choice = node("button", null, "choice");
    choice.type = "button";
    choice.dataset.id = sub.id;
    choice.setAttribute("aria-pressed", String(row === current));
    choice.setAttribute("aria-controls", "delivery");
    const heading = node("span", null, "panel-title");
    heading.append(node("b", "#" + (sub.source_name || spec.channel)),
      node("strong", sub.collection ? "Collecting only" : sub.state, sub.state));
    choice.append(heading, node("span", "To " + spec.conversation, "address"),
      node("small", modes[spec.config.delivery.mode] + " · " + pending + " pending" +
        (spec.selection?.message ? " · Message " + spec.selection.message : "")));
    choice.onclick = () => {
      presentation++;
      selected = sub.id;
      render(rows);
      const chosen = list.querySelector(".chosen .choice");
      chosen.focus({preventScroll:true});
      if (compact.matches) chosen.scrollIntoView({block:"start"});
    };
    if (focusId === sub.id) restore = choice;
    article.append(choice);
    items.append(article);
    if (compact.matches && row === current) items.append(panel);
  }
  const displayed = previous?.querySelector(".chosen .choice")?.dataset.id;
  const panelTop = displayed === current.subscription.id ? el("delivery")?.scrollTop : 0;
  selected = current.subscription.id;
  list.replaceChildren(items, ...(compact.matches ? [] : [panel]));
  el("controls").replaceChildren(controls);
  items.scrollTop = previousTop;
  panel.scrollTop = panelTop || 0;
  restore?.focus({preventScroll:true});
}

compact.addEventListener("change", () => {
  if (snapshot?.subscriptions) render(snapshot.subscriptions);
});

async function refresh() {
  if (refreshing) {
    await refreshing;
    return refresh();
  }
  refreshing = request("status");
  let rendering = false;
  try {
    const data = await refreshing;
    if (bridge.global && data.subscriptions) {
      // The management list omits original settings and content. Load them
      // only when the user explicitly inspects a selected subscription.
      data.subscriptions = data.subscriptions.map(row => ({
        listener:row.listener, pending:row.pending, pending_range:row.pending_range, host:row.host, subscription:{
          ...row, in_flight:row.delivery_id ? {id:row.delivery_id} : null, collection:row.collection,
          spec:{guild:row.guild,channel:row.channel,conversation:row.destination,selection:{message:row.message},
            config:{delivery:{mode:row.mode,interval_seconds:row.interval_seconds}}}
        }
      }));
    }
    const ready = Boolean(data.subscriptions);
    const locked = data.reason === "credential_store_unavailable";
    const invalid = data.reason === "invalid_saved_connection";
    const noTarget = data.reason === "missing_host_identity";
    el("setupTitle").textContent = locked ? "Credential store unavailable" :
      noTarget ? "Select a conversation" : "Connect Discord";
    el("setupHint").textContent = locked
      ? "Restore access to the saved credentials or use a temporary local session. Existing settings stay on this PC."
      : noTarget ? "Open the panel from a conversation with a trusted host identity, or manage subscriptions on your computer." :
        bridge.local ? defaultHint : "Enter the bot token in the local window, authorize in Discord, then return here.";
    el("connectLabel").textContent = bridge.local ? (locked ? "Use a temporary session" : "Connect bot") : "Connect bot locally";
    el("setup").querySelector("details").hidden = locked || noTarget;
    el("removeInvalid").hidden = !invalid || !bridge.local;
    el("savedBots").hidden = ready || !bridge.local || !data.saved_bots;
    const unverified = data.reason === "unverified_default_connection" || data.reason === "invalid_bot_id";
    el("connect").hidden = unverified;
    if (unverified) {
      el("setupTitle").textContent = "Check the selected bot";
      el("setupHint").textContent = "Check GUILD_RELAY_BOT_ID in the launcher. Open a local panel without this variable to review an unreadable default connection.";
      el("setup").querySelector("details").hidden = true;
    }
    if (invalid) {
      el("setupTitle").textContent = "Saved connection is unreadable";
      el("setupHint").textContent = "Remove the invalid credential locally before saving a new connection. Encrypted subscriptions stay on this PC.";
      if (bridge.local) el("connectLabel").textContent = "Use a temporary session";
    }
    if (bridge.global && !ready && snapshot?.subscriptions) {
      presentation++;
      if (sheet.open) sheet.close();
    }
    el("setup").hidden = ready;
    el("privacy").hidden = ready || noTarget;
    el("lifetime").hidden = !ready;
    el("overview").hidden = !ready;
    el("overview").querySelector("h1").textContent = bridge.global || bridge.local ? "Subscriptions" : "This conversation";
    el("account").hidden = bridge.global ? noTarget || locked : !ready || !bridge.local;
    el("account").textContent = bridge.global ? "Choose bot" : "Settings";
    el("connection").dataset.state = ready ? data.connection || "configured" : "offline";
    el("connection").textContent = bridge.global && ready ? data.bot :
      ready ? data.bot + " · " + data.connection :
      noTarget ? "No conversation selected" : locked ? "Access unavailable" : "Disconnected";
    el("lifetime").textContent = ready ? (bridge.local ? "Closing this window stops listeners started here."
      : "Listeners started here stop when the host session ends. Closing this view leaves the host running.") : "";
    // Commit the snapshot only after both columns render. Equal data must
    // repair an interrupted render or a host-restored empty document.
    if (JSON.stringify(snapshot) !== JSON.stringify(data) || (ready && !el("list").childElementCount)) {
      if (ready) {
        rendering = true;
        render(data.subscriptions);
      } else {
        selected = undefined;
        el("controls").replaceChildren();
        el("list").replaceChildren();
      }
      snapshot = data;
    }
    if (refreshError && !sheet.open) {
      if (el("notice").textContent === refreshError) notice("");
      refreshError = undefined;
    }
  } catch (error) {
    el("connection").dataset.state = "offline";
    el("connection").textContent = "Unavailable";
    if (rendering && bridge.global) {
      // Report the failing script position without logging subscription data.
      const position = error.stack?.match(/:(\d+:\d+)\)?$/m)?.[1];
      console.warn("GuildRelay could not render subscriptions", position || "unknown position");
    }
    if (!sheet.open) refreshError = error.message;
    notice(error.message);
  } finally {
    refreshing = false;
  }
}

el("close").onclick = () => sheet.close();
sheet.onclose = () => {
  if (!sheet.open) {
    presentation++;
    el("body").replaceChildren();
    delete el("body").dataset.request;
  }
};
action(el("account"), bridge.global ? chooseBot : settings);
action(el("savedBots"), chooseBot);
action(el("connect"), connect);
action(el("removeInvalid"), () => confirmChange("Remove invalid connection",
  "Remove the unreadable Discord credential from this computer? You will need to reconnect.", async () => {
    await request("forget_invalid");
    sheet.close();
    await refresh();
  }));
for (const help of document.querySelectorAll("[data-help]")) {
  action(help, () => request("help", { page: help.dataset.help }));
}
// Codex can initialize the document before the global tool has opened.
// The launch result triggers the first read, never a management command.
if (bridge.global) {
  bridge.launched.then(() => { if (!snapshot && !refreshing) refresh(); }, error => notice(error.message));
} else refresh();
setInterval(() => { if (!document.hidden && !refreshing) refresh(); }, 4000);
