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

function editorSections(form) {
  const tabs = node("div", null, "editor-tabs");
  tabs.setAttribute("role", "tablist");
  tabs.setAttribute("aria-label", "Subscription settings");
  form.append(tabs);
  const panels = ["General", "Filters", "Messages", "Rules", "Advanced"].map((name, index) => {
    const tab = node("button", name);
    const panel = node("section", null, "editor-section");
    tab.type = "button";
    tab.id = "tab-" + name;
    panel.id = "section-" + name;
    tab.setAttribute("role", "tab");
    tab.setAttribute("aria-controls", panel.id);
    panel.setAttribute("role", "tabpanel");
    panel.setAttribute("aria-labelledby", tab.id);
    tab.onclick = () => select(index);
    tab.onkeydown = event => {
      const count = panels.length;
      const next = {ArrowLeft:(index + count - 1) % count, ArrowRight:(index + 1) % count,
        Home:0, End:count - 1}[event.key];
      if (next === undefined) return;
      event.preventDefault();
      select(next);
      tabs.children[next].focus();
    };
    tabs.append(tab);
    form.append(panel);
    return panel;
  });
  function select(index) {
    panels.forEach((panel, i) => {
      panel.hidden = i !== index;
      tabs.children[i].tabIndex = i === index ? 0 : -1;
      tabs.children[i].setAttribute("aria-selected", String(i === index));
    });
  }
  select(0);
  // Native validation cannot focus a field in a hidden tab.
  form.noValidate = true;
  function reveal(input, message) {
    select(panels.indexOf(input.closest('[role="tabpanel"]')));
    for (let parent = input.parentElement; parent && parent !== form; parent = parent.parentElement) {
      if (parent.tagName === "DETAILS") parent.open = true;
    }
    input.setAttribute("aria-invalid", "true");
    input.setAttribute("aria-describedby", "error");
    const group = input.closest("fieldset") || input;
    group.addEventListener("input", () => {
      input.removeAttribute("aria-invalid");
      input.removeAttribute("aria-describedby");
      if (el("error").textContent === message) notice("");
    }, {once:true});
    input.focus({preventScroll:true});
    // Error text changes the space available above the action bar.
    requestAnimationFrame(() => {
      if (input.isConnected && document.activeElement === input) input.scrollIntoView({block:"center"});
    });
    throw new Error(message);
  }
  const [general, filters, messages, rules, advanced] = panels;
  return {general, filters, messages, rules, advanced, reveal};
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

function edit(sub, template) {
  const original = sub?.spec || template || {};
  const config = original.config || {};
  const selection = original.selection || {};
  const delivery = config.delivery || {};
  const form = node("form", null, "subscription");
  const {general, filters, messages, rules, advanced, reveal} = editorSections(form);
  const hosts = snapshot.hosts || [];
  const discoverable = hosts.filter(host => host.discovery);
  const title = sub ? "Edit subscription" : "New subscription";
  const source = node("div", null, "field-grid");
  const target = node("div", null, "field-grid");
  general.append(source, target);
  if (template) {
    general.prepend(node("small", "Copied task, filters, rules and permissions. Choose a new source and destination. Review access before saving."));
  }
  let guild, channel, link, destination, manual;
  if (sub) {
    source.append(node("h3", "Discord source"), node("div", "#" + (sub.source_name || original.channel), "wide"),
      node("small", "Server " + original.guild + " · Channel " + original.channel +
        (selection.message ? " · Message " + selection.message : "")));
    target.append(node("h3", "Conversation"), node("div", original.conversation, "address wide"),
      node("small", "Read only. To change this channel, message or destination, create another subscription. Existing messages stay here."));
  } else {
    const sourceHeader = node("div", null, "section-title");
    sourceHeader.append(node("h3", "Discord source"));
    source.append(sourceHeader);
    link = field(source, "Discord link", null);
    link.parentNode.className = "wide";
    link.placeholder = "Paste a channel, thread or message link";
    guild = field(source, "Server", "", { "": "Select server" });
    channel = field(source, "Channel or public thread", "", { "": "Select channel" });
    channel.disabled = true;
    guild.parentNode.hidden = channel.parentNode.hidden = !bridge.local;
    link.oninput = () => {
      if (link.value.trim()) {
        guild.value = "";
        channel.replaceChildren(new Option("Select channel", ""));
        channel.disabled = true;
      }
    };
    guild.onchange = async () => {
      const id = guild.value;
      channel.replaceChildren(new Option("Select channel", ""));
      channel.disabled = true;
      if (!id) return;
      link.value = "";
      channel.replaceChildren(new Option("Loading channels…", ""));
      try {
        const result = bridge.local ? await request("channels", {guild:id}) :
          {channels:await directory("channels", {guild:id})};
        if (!bridge.local && form.isConnected && id === guild.value) {
          try { result.threads = await directory("threads", {guild:id}); }
          catch { result.partial = true; }
        }
        if (!form.isConnected || id !== guild.value) return;
        channel.replaceChildren(new Option("Select channel", ""));
        for (const item of result.channels) {
          channel.add(new Option("#" + item.name, item.id));
          for (const thread of result.threads || []) {
            if (thread.parent_id === item.id) channel.add(new Option("#" + item.name + " / " + thread.name, thread.id));
          }
        }
        if (result.partial) notice("Active threads unavailable. Paste a public thread link instead.");
        channel.disabled = !result.channels.length;
        if (channel.disabled) notice("No visible channels. Check permissions or paste a Discord link.");
      } catch (error) {
        if (form.isConnected && id === guild.value) {
          channel.replaceChildren(new Option("Channels unavailable", ""));
          notice(error.message);
        }
      }
    };
    if (!bridge.local && !bridge.global) {
      target.append(node("small", "Destination · This conversation"));
    } else {
      destination = field(target, "Destination", "", { "": "Choose a conversation" });
      destination.parentNode.hidden = true;
      const load = button("Find recent conversations", async () => {
        const result = bridge.local ? await request("targets") : await request("manage", {action:"targets"});
        if (!form.isConnected) return;
        const previous = destination.value;
        destination.replaceChildren(new Option("Choose a conversation", ""));
        for (const item of result.targets) {
          destination.add(new Option((item.name || item.cwd || "Conversation") + " · " + item.id, item.id));
        }
        destination.parentNode.hidden = !result.targets.length;
        if (result.targets.some(item => item.id === previous)) destination.value = previous;
        if (!result.targets.length) notice("No conversations found. Enter an ID or open a conversation first.");
        else destination.focus();
        syncMode();
      });
      const targetHeader = node("div", null, "section-title");
      targetHeader.append(node("h3", "Conversation"));
      if (discoverable.length) targetHeader.append(load);
      target.prepend(targetHeader);
      manual = field(target, bridge.local ? "Conversation ID or reader alias" : "Conversation link or ID", null);
      manual.placeholder = bridge.local ? "Conversation ID or reader:alias" : "Paste a conversation link or ID";
      destination.onchange = () => { if (destination.value) manual.value = ""; syncMode(); };
      manual.oninput = () => { destination.value = ""; syncMode(); };
    }
  }
  const schedule = node("div", null, "field-grid");
  general.append(schedule);
  const mode = field(schedule, "Delivery", delivery.mode || "batch", modes);
  const seconds = field(schedule, "Batch interval in seconds", delivery.interval_seconds || 30);
  const hint = node("small");
  schedule.append(hint);
  const conversation = () => sub ? original.conversation : destination ? destination.value || manual.value.trim() : "current";
  let preferredMode = mode.value;
  function syncMode() {
    const address = conversation();
    const host = hosts.find(h => h.prefix ? address.startsWith(h.prefix) : !address.includes(":") || address.includes("://"));
    if (!mode.disabled) preferredMode = mode.value;
    mode.disabled = !host?.automatic;
    mode.value = mode.disabled ? "on_demand" : preferredMode;
    seconds.parentNode.hidden = mode.value !== "batch";
    hint.textContent = mode.value === "on_demand" ? "No automatic delivery to this conversation." :
      "Choose a dedicated read-only " + host.name + " conversation with networking disabled.";
    refreshRules();
  }
  mode.onchange = syncMode;

  filters.append(node("h3", "Filters and threads"));
  const threads = field(filters, "Include public threads", config.scope?.include_public_threads ?? true);
  const ignore = field(filters, "Ignore this bot’s messages", config.scope?.ignore_self ?? true);
  filters.append(node("small", "Match any value in each group. All filled groups must match. Exclusions always win."));
  const readFilters = filterEditor(filters, config.filter);

  messages.append(node("h3", "Message and post selection"));
  const posts = field(messages, "Posts", selection.posts || "all", { all: "All", first: "First message only", replies: "Replies only" });
  const replies = field(messages, "Only replies to message ID", null);
  replies.value = selection.replies_to || "";
  const owner = field(messages, "Post owner ID", null);
  owner.value = selection.post_owner || "";
  const announcement = field(messages, "Announcement source channel ID", null);
  announcement.value = selection.announcement_source || "";
  const tags = entries(messages, "Forum tag IDs", selection.tags);
  const embeds = entries(messages, "Embed fields", selection.embed_fields);
  messages.append(node("small", "Use Enter to add each tag or field. Leave optional fields blank to skip those restrictions."));
  const task = field(general, "Instructions for the agent", original.task || "");
  task.parentNode.className = "wide";
  task.rows = 3;
  advanced.append(node("h3", "Delivery limits"));
  const busy = field(advanced, "While busy", delivery.busy_policy || "merge",
    busyPolicies);
  const count = field(advanced, "Messages per batch", delivery.max_messages_per_batch || 100);
  const budget = field(advanced, "Input budget in UTF-8 bytes", delivery.max_input_tokens || 8000);
  const capacity = field(advanced, "Backlog limit", delivery.max_pending_messages || 5000);
  const overflow = field(advanced, "At capacity", delivery.overflow || "preserve",
    { preserve: "Preserve", pause: "Pause", latest: "Keep latest" });
  advanced.append(node("h3", "History and attachments"));
  const history = field(advanced, "Allow history reads", selection.allow_history || false);
  const attachments = field(advanced, "Attachments", config.attachments?.mode || "on_demand",
    { on_demand: "On request", metadata_only: "Metadata only", automatic: "Include approved files automatically" });
  const types = checkList(advanced, "Allowed file types", fileTypes, config.attachments?.automatic_types);
  types.classList.add("wide");
  const fileBudget = field(advanced, "Automatic bytes per batch", config.attachments?.max_bytes || 65536);
  fileBudget.max = 4194304;
  attachments.onchange = () => {
    const enabled = attachments.value === "automatic";
    types.hidden = fileBudget.parentNode.hidden = !enabled;
  };
  attachments.onchange();
  const {readRules, refreshRules} = ruleEditor(rules, config.rules || [], mode);
  syncMode();
  const preview = button("Preview", async () => {
    const invalid = form.querySelector("label:not([hidden]) > :invalid");
    if (invalid) reveal(invalid, invalid.validationMessage);
    const to = conversation();
    if (!to) reveal(manual, "Choose a destination or enter its ID.");
    let from;
    if (sub) from = { guild: original.guild, channel: original.channel, message: selection.message };
    else if (link.value.trim()) {
      try { from = await request("source", {link:link.value.trim()}); }
      catch (error) {
        if (form.isConnected) reveal(link, "Check the Discord link. " + error.message);
        return;
      }
      if (!form.isConnected) return;
    } else {
      if (!guild.value || !channel.value) {
        reveal(guild.value && !channel.disabled ? channel : link, "Choose a channel or paste a Discord link.");
      }
      from = { guild: guild.value, channel: channel.value };
    }
    for (const input of [replies, owner, announcement]) {
      if (input.value.trim() && !validId(input.value.trim())) reveal(input, "Enter a numeric Discord ID.");
    }
    if (from.message && replies.value.trim()) reveal(replies, "A single message link cannot also select replies.");
    if (!tags.read().every(validId)) reveal(tags.input, "Use one numeric Discord tag ID per entry.");
    if (attachments.value === "automatic") {
      if (mode.value === "on_demand") reveal(attachments, "Use on-request files for on-demand delivery.");
      if (!checkedValues(types).length) reveal(types.querySelector("input"), "Select at least one file type.");
    }
    const spec = {
      guild: from.guild, channel: from.channel, conversation: to, task: task.value,
      selection: {
        message: from.message || null, replies_to: replies.value.trim() || null, posts: posts.value,
        post_owner: owner.value.trim() || null, announcement_source: announcement.value.trim() || null,
        tags: tags.read(), embed_fields: embeds.read(), allow_history: history.checked
      },
      config: {
        version: 1, filter: readFilters(reveal),
        delivery: { mode: mode.value, busy_policy: busy.value,
          interval_seconds: seconds.validity.valid ? Number(seconds.value) : delivery.interval_seconds || 30,
          max_messages_per_batch: Number(count.value), max_input_tokens: Number(budget.value),
          max_pending_messages: Number(capacity.value), overflow: overflow.value },
        attachments: { mode: attachments.value, automatic_types: checkedValues(types),
          max_bytes: fileBudget.validity.valid ? Number(fileBudget.value) : config.attachments?.max_bytes || 65536 },
        rules: readRules(reveal),
        scope: { include_public_threads: threads.checked, ignore_self: ignore.checked }
      }
    };
    let checked;
    try {
      checked = await request("preview", {spec, ...(sub && bridge.global ? {item:reference(sub)} : {})});
    } catch (error) {
      if (!form.isConnected) return;
      if (manual && error.message === "invalid_or_unsupported_target") {
        reveal(manual, "Use a conversation link or ID supported by this host.");
      }
      throw error;
    }
    if (!sheet.open || !form.isConnected) return;
    const actions = node("div", null, "actions editor-actions");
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
    actions.append(button("Back", () => {
      show(title, form);
      form.querySelector('[aria-selected="true"]').focus();
    }),
      button("Save stopped", () => save(false)));
    if (!sub || bridge.local) actions.append(button("Save and start", () => save(true), "primary"));
    const review = node("section", null, "subscription review");
    const summary = node("div", null, "review-summary stack");
    const sourceName = checked.source?.name || sub?.source_name ||
      (channel?.value === from.channel ? channel.selectedOptions[0].text.replace(/^#/, "") : undefined);
    const route = routeSummary({spec:checked.spec,source_name:sourceName});
    if (destination?.value) route.append(node("small", destination.selectedOptions[0].text));
    summary.append(route, node("p", deliveryConsent(checked.spec.config.delivery.mode)));
    if (checked.access_checked === false) summary.append(node("small", "Source access is checked when you save."));
    if (sub) summary.append(node("p", "Saving keeps the inbox. Incompatible changes are rejected." +
      (bridge.local ? "" : " Monitoring stays stopped.")));
    summary.append(settingsSummary(checked.spec, sub?.spec));
    review.append(summary, actions);
    show("Approve subscription", review);
    actions.firstElementChild.focus();
  }, "primary");
  const footer = node("div", null, "actions editor-actions");
  footer.append(button("Cancel", () => sheet.close()), preview);
  form.append(footer);
  form.onsubmit = event => { event.preventDefault(); preview.click(); };
  show(title, form);
  if (!sub && !bridge.local) {
    const browse = button("Choose server and channel", async () => {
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
      guild.parentNode.hidden = channel.parentNode.hidden = !servers.length;
      if (!servers.length) notice("No shared servers. Check bot access or paste a Discord link.");
      else guild.focus();
    });
    source.querySelector(".section-title").append(browse);
  }
  if (!sub && bridge.local) request("guilds").then(result => {
    for (const [id, name] of result.guilds) guild.add(new Option(name, id));
    if (!result.guilds.length && form.isConnected) notice("No shared servers. Check bot installation and account access.");
  }).catch(error => { if (form.isConnected) notice(error.message); });
}
