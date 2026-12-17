"use strict";
const bridge = (() => {
  let sequence = 0;
  let origin;
  const waiting = new Map();
  const version = "2026-01-26";
  const globalView = "__GUILD_RELAY_VIEW__" === "global";
  let launchComplete;
  const viewId = Array.from(crypto.getRandomValues(new Uint8Array(16)),
    byte => byte.toString(16).padStart(2, "0")).join("");

  function send(packet) {
    window.parent.postMessage({jsonrpc: "2.0", ...packet}, !origin || origin === "null" ? "*" : origin);
  }

  function rpc(method, params, timeout = 60000) {
    return new Promise((resolve, reject) => {
      const id = ++sequence;
      const timer = setTimeout(() => {
        waiting.delete(id);
        reject(new Error("Host did not respond. Check status before retrying. To open locally, run guild-relay panel."));
      }, timeout);
      waiting.set(id, {resolve, reject, timer});
      send({id, method, params});
    });
  }

  function theme(context) {
    if (["dark", "light"].includes(context?.theme)) document.documentElement.style.colorScheme = context.theme;
  }

  window.addEventListener("message", event => {
    if (event.source !== window.parent || (origin !== undefined && event.origin !== origin)) return;
    const packet = event.data;
    if (packet?.jsonrpc !== "2.0") return;
    if (packet.method) {
      if (packet.method === "ui/notifications/tool-result") launchComplete?.();
      if (origin !== undefined && packet.method === "ui/notifications/host-context-changed") theme(packet.params);
      if (origin !== undefined && packet.id !== undefined &&
          ["ping", "ui/resource-teardown"].includes(packet.method)) send({id: packet.id, result: {}});
      return;
    }
    const pending = waiting.get(packet.id);
    if (!pending) return;
    origin = event.origin;
    waiting.delete(packet.id);
    clearTimeout(pending.timer);
    if (packet.error) pending.reject(new Error("Host declined this request."));
    else pending.resolve(packet.result);
  });

  const ready = rpc("ui/initialize", {
    appInfo: {name: "GuildRelay", version: "__GUILD_RELAY_VERSION__"}, appCapabilities: {}, protocolVersion: version
  }, 5000).then(result => {
    if (result?.protocolVersion !== version) throw new Error("Unsupported host. Run guild-relay panel locally.");
    theme(result.hostContext);
    // The host may initialize the document before it calls the global tool.
    // A restored view can reuse an existing launch without replaying its result.
    const launch = globalView && new Promise(resolve => {
      const timer = setTimeout(resolve, 1500);
      launchComplete = () => { clearTimeout(timer); resolve(); };
    });
    send({method: "ui/notifications/initialized", params: {}});
    new ResizeObserver(() => send({method: "ui/notifications/size-changed", params: {
      height: Math.ceil(document.body.getBoundingClientRect().height)
    }})).observe(document.body);
    return launch;
  });

  return {
    local: false,
    global: globalView,
    async send(input) {
      await ready;
      if (input.op === "help") {
        const urls = {
          guide: "https://docs.discord.com/developers/quick-start/getting-started",
          portal: "https://discord.com/developers/applications",
          token: "https://support-dev.discord.com/hc/en-us/articles/6470840524311-Why-can-t-I-copy-my-bot-s-token"
        };
        await rpc("ui/open-link", {url: urls[input.page]});
        return {status: "ok"};
      }
      const name = this.global ? "guild_relay_manager" : "guild_relay";
      const args = this.global ? {...input, view_id:viewId} : input;
      const approval = !this.global && ["apply", "manage"].includes(input.op);
      const result = await rpc("tools/call", {name, arguments: args}, approval ? 310000 : 60000);
      if (!result?.structuredContent) throw new Error("Missing GuildRelay response. Check the host connection.");
      return result.structuredContent;
    }
  };
})();
