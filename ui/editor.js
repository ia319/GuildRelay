"use strict";

function field(parent, text, value, choices) {
  const label = node("label", text);
  const input = node(choices ? "select" : typeof value === "string" ? "textarea" : "input");
  if (choices) {
    for (const [key, name] of Object.entries(choices)) input.add(new Option(name, key));
    input.value = value;
  } else if (typeof value === "boolean") {
    input.type = "checkbox";
    input.checked = value;
  } else if (typeof value === "number") {
    Object.assign(input, { type: "number", min: 1, max: 4294967295, required: true, value });
  } else {
    input.value = value || "";
    if (input.tagName === "TEXTAREA") input.rows = 2;
  }
  label.append(input);
  parent.append(label);
  return input;
}

function group(parent, title) {
  const box = node("details", null, "stack");
  box.append(node("summary", title));
  parent.append(box);
  return box;
}

// Directory calls are paged for agent clients. Keep the picker bounded and
// accept exact links even when discovery is disabled or incomplete.
async function directory(op, fields = {}) {
  const values = [];
  let after, partial = false;
  do {
    const page = await request(op, {...fields, after, limit:100});
    values.push(...page[op]);
    after = page.next_after;
    partial ||= page.partial;
  } while (after && values.length < 500);
  if (after || partial) notice("Some results are missing. Paste an exact Discord link instead.");
  return values;
}

function edit(sub) {
  const original = sub?.spec || {};
  const config = original.config || {};
  const selection = original.selection || {};
  const delivery = config.delivery || {};
  const form = node("form", null, "subscription");
  const hosts = snapshot.hosts || [];
  const discoverable = hosts.filter(host => host.discovery);
  const title = sub ? "Edit subscription" : "New subscription";
  const source = node("div", null, "stack pickers");
  const target = node("div", null, "stack");
  form.append(source, target);
  let guild, channel, link, destination, manual;
  if (sub) {
    source.append(node("h3", "#" + (sub.source_name || original.channel) + " → " + original.conversation),
      node("small", "Create another subscription to change the source or destination."));
  } else {
    link = field(source, "Discord link", null);
    link.placeholder = "Paste a channel, thread or message link";
    if (original.guild && original.channel) {
      link.value = "https://discord.com/channels/" + original.guild + "/" + original.channel
        + (selection.message ? "/" + selection.message : "");
    }
    guild = field(source, "Or choose a server", "", { "": "Select server" });
    channel = field(source, "Channel or public thread", "", { "": "Select channel" });
    channel.disabled = true;
    link.oninput = () => {
      guild.disabled = Boolean(link.value.trim());
      channel.disabled = guild.disabled || !guild.value;
    };
    link.oninput();
    guild.onchange = async () => {
      const id = guild.value;
      channel.replaceChildren(new Option("Select channel", ""));
      channel.disabled = true;
      if (!id) return;
      try {
        const result = bridge.local ? await request("channels", {guild:id}) :
          {channels:await directory("channels", {guild:id})};
        if (!bridge.local && form.isConnected && id === guild.value) {
          try { result.threads = await directory("threads", {guild:id}); }
          catch { result.partial = true; }
        }
        if (!form.isConnected || id !== guild.value) return;
        for (const item of result.channels) {
          channel.add(new Option("#" + item.name, item.id));
          for (const thread of result.threads || []) {
            if (thread.parent_id === item.id) channel.add(new Option("#" + item.name + " / " + thread.name, thread.id));
          }
        }
        if (result.partial) notice("Active threads unavailable. Paste a public thread link instead.");
        channel.disabled = Boolean(link.value.trim());
      } catch (error) {
        if (form.isConnected && id === guild.value) notice(error.message);
      }
    };
    if (!bridge.local && !bridge.global) {
      target.append(node("small", "Destination · This conversation"));
    } else {
      destination = field(target, "Destination", "", { "": "Choose a conversation" });
      const load = button("Find recent conversations", async () => {
        const result = bridge.local ? await request("targets") : await request("manage", {action:"targets"});
        destination.replaceChildren(new Option("Choose a conversation", ""));
        for (const item of result.targets) {
          destination.add(new Option((item.name || item.cwd || "Conversation") + " · " + item.id, item.id));
        }
        if (!result.targets.length) notice("No open conversations found. Open a restricted analysis conversation first.");
      }, "link");
      if (discoverable.length) target.append(load);
      manual = field(target, bridge.local ? "Or enter an ID or reader alias" : "Or paste a conversation link or ID", null);
      manual.placeholder = ["Conversation ID", ...hosts.filter(h => h.prefix).map(h => h.prefix + "alias")].join(" or ");
      manual.value = original.conversation || "";
      destination.onchange = () => { if (destination.value) manual.value = ""; syncMode(); };
      manual.oninput = () => { destination.value = ""; syncMode(); };
    }
  }
  const mode = field(form, "Delivery", delivery.mode || "batch", modes);
  const seconds = field(form, "Batch interval in seconds", delivery.interval_seconds || 30);
  const hint = node("small");
  form.append(hint);
  const conversation = () => sub ? original.conversation : destination ? destination.value || manual.value.trim() : "current";
  function syncMode() {
    const address = conversation();
    const host = hosts.find(h => h.prefix ? address.startsWith(h.prefix) : !address.includes(":") || address.includes("://"));
    mode.disabled = !host?.automatic;
    if (mode.disabled) mode.value = "on_demand";
    seconds.parentNode.hidden = mode.value !== "batch";
    hint.textContent = mode.value === "on_demand" ? "No automatic delivery to this conversation." :
      "Choose a dedicated read-only " + host.name + " conversation with networking disabled.";
  }
  mode.onchange = syncMode;
  syncMode();

  const filters = group(form, "Filters and threads");
  const threads = field(filters, "Include public threads", config.scope?.include_public_threads ?? true);
  const ignore = field(filters, "Ignore this bot’s messages", config.scope?.ignore_self ?? true);
  filters.append(node("small", "Leave blank to accept all. Enter one value per line. Exclusions win."));
  const values = {};
  for (const [key, label] of Object.entries({
    include_keywords: "Include keywords", exclude_keywords: "Exclude keywords",
    include_author_ids: "Include author IDs", exclude_author_ids: "Exclude author IDs",
    include_role_ids: "Include role IDs", exclude_role_ids: "Exclude role IDs",
    include_patterns: "Include regular expressions", exclude_patterns: "Exclude regular expressions",
    include_message_types: "Include message type numbers", exclude_message_types: "Exclude message type numbers",
    include_sources: "Include sources (user, bot, webhook)", exclude_sources: "Exclude sources",
    include_attachment_types: "Attachment types"
  })) values[key] = field(filters, label, (config.filter?.[key] || []).join("\n"));

  const sources = group(form, "Message and post selection");
  const posts = field(sources, "Posts", selection.posts || "all", { all: "All", first: "First message only", replies: "Replies only" });
  const replies = field(sources, "Only replies to message ID", null);
  replies.value = selection.replies_to || "";
  const owner = field(sources, "Post owner ID", null);
  owner.value = selection.post_owner || "";
  const announcement = field(sources, "Announcement source channel ID", null);
  announcement.value = selection.announcement_source || "";
  const tags = field(sources, "Forum tag IDs, one per line", (selection.tags || []).join("\n"));
  const embeds = field(sources, "Embed fields, one per line", (selection.embed_fields || []).join("\n"));
  const advanced = group(form, "Delivery rules and access");
  const task = field(advanced, "Instructions for the agent", original.task || "");
  const busy = field(advanced, "While busy", delivery.busy_policy || "merge",
    { merge: "Merge", queue: "Queue", steer: "Steer" });
  const count = field(advanced, "Messages per batch", delivery.max_messages_per_batch || 100);
  const budget = field(advanced, "Input token budget", delivery.max_input_tokens || 8000);
  const capacity = field(advanced, "Backlog limit", delivery.max_pending_messages || 5000);
  const overflow = field(advanced, "At capacity", delivery.overflow || "preserve",
    { preserve: "Preserve", pause: "Pause", latest: "Keep latest" });
  const history = field(advanced, "Allow history reads", selection.allow_history || false);
  const attachments = field(advanced, "Attachments", config.attachments?.mode || "on_demand",
    { on_demand: "On request", metadata_only: "Metadata only", automatic: "Include approved files automatically" });
  const types = field(advanced, "Automatic MIME types, one per line", (config.attachments?.automatic_types || []).join("\n"));
  types.placeholder = "text/plain";
  const fileBudget = field(advanced, "Automatic bytes per batch", config.attachments?.max_bytes || 65536);
  fileBudget.max = 4194304;
  attachments.onchange = () => {
    const enabled = attachments.value === "automatic";
    types.required = enabled;
    types.parentNode.hidden = fileBudget.parentNode.hidden = !enabled;
  };
  attachments.onchange();
  const rules = field(advanced, "Ordered rules (JSON array)", JSON.stringify(config.rules || [], null, 2));
  const lines = input => input.value.split("\n").filter(line => line.trim());
  const preview = button("Preview", async () => {
    if (!form.reportValidity()) return;
    const to = conversation();
    if (!to) throw new Error("Select a conversation or enter a reader alias.");
    const from = sub ? { guild: original.guild, channel: original.channel, message: selection.message }
      : link.value.trim() ? await request("source", { link: link.value.trim() })
      : { guild: guild.value, channel: channel.value };
    if (!from.guild || !from.channel) throw new Error("Choose a channel or paste a Discord link.");
    let ordered;
    try { ordered = JSON.parse(rules.value); }
    catch { throw new Error("Check the JSON in delivery rules."); }
    const spec = {
      guild: from.guild, channel: from.channel, conversation: to, task: task.value,
      selection: {
        message: from.message || null, replies_to: replies.value.trim() || null, posts: posts.value,
        post_owner: owner.value.trim() || null, announcement_source: announcement.value.trim() || null,
        tags: lines(tags), embed_fields: lines(embeds), allow_history: history.checked
      },
      config: {
        version: 1, filter: Object.fromEntries(Object.entries(values).map(([key, input]) => [key, lines(input)])),
        delivery: { mode: mode.value, busy_policy: busy.value, interval_seconds: Number(seconds.value),
          max_messages_per_batch: Number(count.value), max_input_tokens: Number(budget.value),
          max_pending_messages: Number(capacity.value), overflow: overflow.value },
        attachments: { mode: attachments.value, automatic_types: lines(types), max_bytes:Number(fileBudget.value) }, rules: ordered,
        scope: { include_public_threads: threads.checked, ignore_self: ignore.checked }
      }
    };
    for (const key of ["include_message_types","exclude_message_types"]) {
      spec.config.filter[key] = spec.config.filter[key].map(value => {
        if (!/^\d+$/.test(value) || Number(value) > 65535) throw new Error("Enter one message type number per line.");
        return Number(value);
      });
    }
    const checked = await request("preview", { spec });
    if (!sheet.open || !form.isConnected) return;
    const actions = node("div", null, "actions");
    const save = async start => {
      for (const control of actions.children) control.disabled = true;
      let result;
      try {
        if (!bridge.local) {
          result = sub ? await request("manage", {action:"edit", item:reference(sub), spec:checked.spec}) :
            await request("apply", {spec:checked.spec, start});
          selected = result.id;
          sheet.close();
          await refresh();
          if (result.status === "start_failed") notice("Saved, but monitoring did not start. " + result.reason);
          return;
        }
        result = await request("apply", { spec: checked.spec, ...(sub ? reference(sub) : {}) });
      } finally {
        for (const control of actions.children) control.disabled = false;
      }
      selected = result.subscription.id;
      sheet.close();
      try {
        if (start) await request("start", reference(result.subscription));
      } finally {
        await refresh();
      }
    };
    actions.append(button("Back", () => show(title, form)),
      button("Save stopped", () => save(false)));
    if (!sub || bridge.local) actions.append(button("Save and start", () => save(true), "primary"));
    show("Approve subscription", node("h3", "#" + (checked.source?.name || from.channel) + " → " + checked.spec.conversation),
      node("p", deliveryConsent(checked.spec.config.delivery.mode)),
      node("pre", JSON.stringify(checked.spec, null, 2)), actions);
    if (sub) actions.before(node("p", "Saved messages stay in the inbox. If pending messages conflict with these settings, the edit will stop for review.", "blocked"));
  }, "primary");
  form.append(preview);
  form.onsubmit = event => { event.preventDefault(); preview.click(); };
  show(title, form);
  if (!sub && !bridge.local) {
    const browse = button("Browse Discord", async () => {
      const servers = await directory("guilds");
      if (!form.isConnected) return;
      const previous = guild.value;
      guild.replaceChildren(new Option("Select server", ""));
      for (const server of servers) guild.add(new Option(server.name, server.id));
      if (servers.some(server => server.id === previous)) {
        guild.value = previous;
      } else {
        channel.replaceChildren(new Option("Select channel", ""));
        channel.disabled = true;
      }
      guild.disabled = Boolean(link.value.trim());
      if (!servers.length) notice("No shared servers. Check Discord access.");
    }, "link");
    source.insertBefore(browse, guild.parentNode);
  }
  if (!sub && bridge.local) request("guilds").then(result => {
    for (const [id, name] of result.guilds) guild.add(new Option(name, id));
    if (!result.guilds.length && form.isConnected) notice("No shared servers. Check bot installation and account access.");
  }).catch(error => { if (form.isConnected) notice(error.message); });
}
