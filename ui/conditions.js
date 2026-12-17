"use strict";

const senders = {user:"Users", bot:"Bots", webhook:"Webhooks"};
const fileTypes = {"image/png":"PNG", "image/jpeg":"JPEG", "image/webp":"WebP",
  "image/gif":"GIF", "application/pdf":"PDF", "text/plain":"Plain text"};
const busyPolicies = {merge:"Merge updates", queue:"Wait for the next turn", steer:"Send during the current turn"};
const changes = {content:"Text", attachments:"Attachments", embeds:"Embeds", mentions:"Mentions", roles:"Roles"};

function checkList(parent, title, choices, initial = []) {
  const box = node("fieldset", null, "checks");
  box.append(node("legend", title));
  for (const [key, name] of Object.entries(choices)) {
    const input = field(box, name, initial.includes(key));
    input.value = key;
  }
  parent.append(box);
  return box;
}

function checkedValues(box) {
  return Array.from(box.querySelectorAll("input:checked"), input => input.value);
}

// Keep literal commas and spaces. Only a line break in a new entry separates values.
function entries(parent, title, initial = []) {
  const box = node("div", null, "entries");
  const tokens = node("div", null, "tokens");
  const input = field(box, title, "");
  input.rows = 1;
  input.placeholder = "One per line";
  function add(value) {
    const item = node("span", null, "token");
    const remove = button("×", () => {
      item.remove();
      input.dispatchEvent(new Event("input", {bubbles:true}));
      input.focus();
    });
    remove.setAttribute("aria-label", "Remove " + value);
    item.append(node("span", value), remove);
    item.dataset.value = value;
    tokens.append(item);
  }
  for (const value of initial) add(String(value));
  const draft = () => input.value.split("\n").filter(line => line.trim());
  function commit() {
    draft().forEach(add);
    input.value = "";
    input.focus();
  }
  const append = button("Add", commit);
  append.setAttribute("aria-label", "Add to " + title);
  input.onkeydown = event => {
    if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      commit();
    }
  };
  box.append(append, tokens);
  parent.append(box);
  return {input, read:() => [...Array.from(tokens.children, item => item.dataset.value), ...draft()]};
}

function validId(value) {
  return /^[1-9]\d{0,19}$/.test(value) && (value.length < 20 || value <= "18446744073709551615");
}

const filterLabels = {
  include_keywords:"Include keywords", exclude_keywords:"Exclude keywords",
  include_sources:"Include senders", exclude_sources:"Exclude senders",
  include_author_ids:"Include author IDs", exclude_author_ids:"Exclude author IDs",
  include_role_ids:"Include role IDs", exclude_role_ids:"Exclude role IDs",
  include_message_types:"Include message type numbers", exclude_message_types:"Exclude message type numbers",
  include_patterns:"Include regular expressions", exclude_patterns:"Exclude regular expressions",
  include_attachment_types:"Attachment types"
};

function filterEditor(parent, initial = {}) {
  const group = node("div", null, "field-grid filter-grid");
  group.append(node("small", "Press Enter or Add for each value. Paste multiple lines to add several. Commas are literal."));
  const fields = {};
  for (const [key, title] of Object.entries(filterLabels)) {
    if (key.endsWith("_message_types")) {
      const holder = node("div", null, "stack");
      const values = initial[key] || [];
      const choices = checkList(holder, key.startsWith("include") ? "Include message types" : "Exclude message types",
        {"0":"Regular", "19":"Reply"}, values.map(String));
      const other = entries(holder, title, values.filter(n => n !== 0 && n !== 19));
      other.input.placeholder = "Other Discord codes";
      group.append(holder);
      fields[key] = {input:other.input, read:() => [...checkedValues(choices), ...other.read()]};
    } else if (key.endsWith("_sources")) {
      const choices = checkList(group, title, senders, initial[key]);
      fields[key] = {read:() => checkedValues(choices)};
    } else {
      const entry = entries(group, title, initial[key]);
      if (key === "include_attachment_types") entry.input.placeholder = "image/* or image/png";
      fields[key] = entry;
    }
  }
  parent.append(group);
  return reveal => {
    const filter = {};
    for (const [key, entry] of Object.entries(fields)) {
      const values = entry.read();
      if (key.endsWith("_ids") && !values.every(validId)) reveal(entry.input, "Use one numeric Discord ID per entry.");
      if (key.endsWith("_message_types")) {
        if (values.some(v => !/^\d+$/.test(v) || Number(v) > 65535)) reveal(entry.input, "Use one message type number from 0 to 65535 per entry.");
        filter[key] = [...new Set(values.map(Number))];
      } else filter[key] = values;
    }
    return filter;
  };
}

function ruleEditor(section, initial, mode) {
  const hint = node("small");
  const list = node("div", null, "rule-list stack wide");
  const rules = [];
  const events = {"message.create":"New message", "message.update":"Message edited"};
  const add = button("Add rule", () => {
    const rule = insert({});
    update();
    rule.open = true;
    rule.querySelector("select").focus();
  });
  const header = node("div", null, "section-title");
  header.append(node("h3", "Delivery rules"), add);
  section.append(header, hint, list);

  function update() {
    hint.textContent = mode.value === "on_demand" ? "On-demand delivery overrides every rule. Saved rules stay inactive." :
      "The first matching rule wins after subscription filters. Otherwise new messages follow General and edits are sent immediately.";
    rules.forEach((rule, index) => {
      rule.summary.textContent = (index + 1) + ". " + events[rule.event.value] + " → " + modes[rule.mode.value];
      rule.up.disabled = index === 0;
      rule.down.disabled = index === rules.length - 1;
    });
  }
  function insert(original) {
    const box = node("details", null, "rule");
    const summary = node("summary");
    const body = node("div", null, "field-grid");
    const event = field(body, "When", original.event || "message.create", events);
    const delivery = field(body, "Delivery", original.mode || "immediate", modes);
    const busy = field(body, "While busy", original.busy_policy || "merge", busyPolicies);
    const changed = checkList(body, "Any of these changed", changes, original.changed_fields_any);
    const extra = node("details", null, "wide");
    extra.append(node("summary", "Additional filters"));
    // A collapsed rule can keep its original filters until the user edits them.
    let read;
    extra.addEventListener("toggle", () => {
      if (extra.open && !read) read = filterEditor(extra, original.filter);
    });
    const controls = node("div", null, "actions wide");
    const up = node("button", "Move up");
    const down = node("button", "Move down");
    up.type = down.type = "button";
    const rule = {box, summary, event, mode:delivery, busy, changed, up, down,
      read:reveal => read ? read(reveal) : original.filter || {}};
    function move(step) {
      const index = rules.indexOf(rule);
      rules.splice(index, 1);
      rules.splice(index + step, 0, rule);
      list.insertBefore(box, rules[index + step + 1]?.box || null);
      update();
      summary.focus();
    }
    up.onclick = () => move(-1);
    down.onclick = () => move(1);
    controls.append(up, down, button("Remove rule", () => {
      rules.splice(rules.indexOf(rule), 1);
      box.remove();
      update();
      add.focus();
    }, "link danger"));
    function syncFields() {
      changed.hidden = event.value !== "message.update";
      busy.parentNode.hidden = delivery.value === "on_demand";
    }
    event.onchange = delivery.onchange = () => {
      syncFields();
      update();
    };
    body.append(extra, controls);
    box.append(summary, body);
    syncFields();
    rules.push(rule);
    list.append(box);
    return box;
  }
  initial.forEach(insert);
  const readRules = reveal => rules.map(rule => ({
    event:rule.event.value, mode:rule.mode.value, busy_policy:rule.busy.value,
    changed_fields_any:rule.changed.hidden ? [] : checkedValues(rule.changed),
    filter:rule.read(reveal)
  }));
  return {readRules, refreshRules:update};
}
