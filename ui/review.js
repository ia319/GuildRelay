"use strict";

// Discord fields and saved instructions are untrusted. Render all values as text.
function rawData(value) {
  const details = node("details", null, "raw-data");
  details.append(node("summary", "Show JSON"));
  details.addEventListener("toggle", () => {
    if (details.open && !details.querySelector("pre")) {
      details.append(node("pre", JSON.stringify(value, null, 2)));
    }
  });
  return details;
}

function filterSummary(filter = {}) {
  const lines = [];
  for (const [field, label] of Object.entries(filterLabels)) {
    const values = filter[field];
    if (!values?.length) continue;
    const text = values.map(value => {
      if (field.endsWith("_sources")) return senders[value];
      if (field.endsWith("_message_types")) return ({0:"Regular",19:"Reply"})[value] || value;
      return JSON.stringify(value);
    });
    lines.push(label + " · " + text.join(" or "));
  }
  return lines.join("\n");
}

function settingRows(spec) {
  const {delivery, filter, scope, attachments, rules} = spec.config;
  const selection = spec.selection || {};
  const automatic = attachments?.mode === "automatic";
  const defaults = delivery.mode === "batch" ? "Every " + delivery.interval_seconds + " seconds" : modes[delivery.mode];
  const policies = (rules || []).map((rule, index) => {
    const when = rule.event === "message.create" ? "New message" : "Message edited";
    const fields = rule.changed_fields_any?.map(value => changes[value]).join(" or ");
    const busy = rule.mode === "on_demand" ? "" : " · " + busyPolicies[rule.busy_policy];
    return [(index + 1) + ". " + when + (fields ? " (" + fields + ")" : "") + " → " + modes[rule.mode] + busy,
      filterSummary(rule.filter)].filter(Boolean).join("\n");
  });
  const rows = {
    "New messages":defaults,
    "While busy":busyPolicies[delivery.busy_policy],
    "Edits":delivery.mode === "on_demand" ? "On demand" : "Immediate during a turn unless a rule matches",
    "Instructions":spec.task || "None",
    "Public threads":scope?.include_public_threads && !selection.message && !selection.replies_to ? "Included" : "Excluded",
    "This bot":scope?.ignore_self ? "Ignored" : "Eligible",
    "Filters":filterSummary(filter) || "No extra filters",
    "Posts":({first:"First message only",replies:"Replies only",all:"All"})[selection.posts],
    "Replies to":selection.replies_to,
    "Post owner":selection.post_owner,
    "Announcement source":selection.announcement_source,
    "Forum tags":selection.tags?.join(", "),
    "Embed fields":selection.embed_fields?.join(", "),
    "History reads":selection.allow_history ? "Allowed" : "Off",
    "Attachments":automatic ? "Automatic · " + attachments.automatic_types.map(type => fileTypes[type]).join(", ") +
      " · " + attachments.max_bytes + " bytes per batch" : attachments?.mode === "metadata_only" ? "Metadata only" : "On request",
    "Delivery rules":policies.length ? (delivery.mode === "on_demand" ? "Inactive while on demand" : "First match wins") +
      "\n" + policies.join("\n") : "Use defaults",
    "Messages per batch":delivery.max_messages_per_batch,
    "Input bytes":delivery.max_input_tokens,
    "Backlog limit":delivery.max_pending_messages,
    "At capacity":({preserve:"Preserve",pause:"Pause",latest:"Keep latest"})[delivery.overflow]
  };
  return rows;
}

function settingsSummary(spec, previous) {
  const summary = node("div", null, "settings-summary stack");
  const before = previous && settingRows(previous);
  const fields = node("dl", null, "detail-fields");
  const changed = node("dl", null, "detail-fields");
  for (const [name, value] of Object.entries(settingRows(spec))) {
    const prior = before?.[name];
    if (!value && !prior) continue;
    if (before && prior !== value) {
      const update = node("dd", value || "None");
      update.append(node("small", "Previously · " + (prior || "None")));
      changed.append(node("dt", name), update);
    } else fields.append(node("dt", name), node("dd", value));
  }
  if (changed.childElementCount) summary.append(node("h3", "Changes"), changed);
  if (fields.childElementCount) summary.append(node("h3", before ? "Unchanged settings" : "Settings"), fields);
  summary.append(rawData(spec));
  return summary;
}

function messageList(content) {
  const list = node("div", null, "messages stack");
  const kinds = {"message.create":"New message", "message.update":"Edited", "message.delete":"Deleted",
    "subscription.retract":"No longer included"};
  for (const event of content?.events || []) {
    const message = event.message;
    const entry = node("div", null, "route");
    entry.append(node("b", kinds[event.type] || event.type),
      node("small", "Message " + message.id + (event.received_at ? " · " + new Date(event.received_at).toLocaleString() : "")));
    if (message.content) entry.append(node("div", message.content));
    if (message.attachments?.length) entry.append(node("small", "Attachments · " + message.attachments.length));
    list.append(entry);
  }
  if (!list.childElementCount) list.append(node("p", "No matching messages."));
  if (content?.partial) list.append(node("p", "Only part of the requested history is shown."));
  if (content) list.append(rawData(content));
  return list;
}
