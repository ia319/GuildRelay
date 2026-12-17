"""Exercise the same bundled assets with synthetic transports in Chromium."""
import os
from pathlib import Path
import tomllib
from playwright.sync_api import sync_playwright

ui = Path(__file__).resolve().parents[1] / "ui"
version = tomllib.loads((ui.parent / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]


def asset(name):
    return (ui / name).read_text(encoding="utf-8")


def document(bridge, view="thread"):
    return (asset("index.html")
            .replace("<!-- brand -->", (ui.parent / "assets/guild-relay.svg").read_text(encoding="utf-8"))
            .replace("/* styles */", asset("styles.css"))
            .replace("/* bridge */", asset(f"bridges/{bridge}.js"))
            .replace("__GUILD_RELAY_VERSION__", version)
            .replace("__GUILD_RELAY_VIEW__", view)
            .replace("/* conditions */", asset("conditions.js"))
            .replace("/* review */", asset("review.js"))
            .replace("/* editor */", asset("editor.js"))
            .replace("/* app */", asset("app.js")))


def fits(page):
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    assert page.evaluate("[...document.querySelectorAll('dialog[open]')].every(e=>e.scrollWidth <= e.clientWidth)")


def local(page):
    page.evaluate("""() => {
      window.calls = [];
      window.response = {status:'needs_user_action',reason:'bot_not_connected'};
      window.ipc = { postMessage(raw) {
        const {id,input} = JSON.parse(raw);
        calls.push(input);
        const reply = {
          profiles:{profiles:[{name:'Demo',id:'7'},{name:'Second bot',id:'8'}]},
          select_bot:{status:'ok',bot_id:input.bot_id},
          status:response, guilds:{guilds:[['1','Workshop']]},
          stop_all:{status:"partial",failed:1,results:[
            {status:"error",id:"a",reason:"version conflict"},{status:"ok",id:"b",state:"stopped"}
          ]},
          channels:{channels:[{id:'2',name:'news'}],threads:[{parent_id:'2',id:'3',name:'Updates'}]},
          targets:{targets:[{id:'thread',name:'Research'}]},
          source:{guild:'1',channel:'2',message:'6'},
          preview:{spec:input.spec,source:{name:'news'}},
          apply:{subscription:{id:'binding',version:1}}
        }[input.op] || {status:'cancelled'};
        queueMicrotask(() => bridge.receive(id,reply));
      }};
    }""")
    page.set_content(document("webview"))
    page.wait_for_selector("#connect")
    for selector in (".brand svg", "#setup > svg"):
        assert page.locator(selector).is_visible()
        assert page.locator(selector).evaluate("svg => svg.getBBox().width > 0")
    assert page.evaluate("calls.map(v=>v.op)") == ["status"]
    assert page.locator("[type=password]").count() == 0
    assert page.get_by_role("button", name="Connect bot", exact=True).is_visible()
    assert page.locator("#privacy").is_visible()
    assert page.evaluate("document.body.scrollHeight <= innerHeight")
    page.get_by_text("How to set up a bot", exact=True).press("Enter")
    assert page.locator("[data-help=guide]").is_visible()
    if page.viewport_size["width"] >= 940:
        assert page.evaluate("document.body.scrollHeight <= innerHeight")
    fits(page)
    page.click("#connect")
    assert page.inner_text("#notice") == "Connection cancelled."
    page.evaluate("""() => {
      response = {...response, reason:'credential_store_unavailable'};
      return refresh();
    }""")
    assert page.inner_text("#setupTitle") == "Credential store unavailable"
    assert page.inner_text("#connect") == "Use a temporary session"
    assert page.locator("summary").is_hidden()
    assert page.locator("#removeInvalid").is_hidden()
    page.evaluate("""() => {
      response = {...response, reason:'invalid_saved_connection'};
      return refresh();
    }""")
    page.click("#removeInvalid")
    assert not page.evaluate("calls.some(v=>v.op==='forget_invalid')")
    page.locator("dialog").get_by_role("button", name="Remove invalid connection").click()
    assert page.evaluate("calls.filter(v=>v.op==='forget_invalid').length") == 1
    fits(page)
    page.evaluate("""() => {
      response = {bot:'<img src=x onerror=fail()>',connection:'configured',subscriptions:[],
        hosts:[{key:'codex',name:'Codex',prefix:'',discovery:true,automatic:true},
          {key:'reader',name:'Reader',prefix:'reader:',discovery:false,automatic:false}]};
      return refresh();
    }""")
    page.wait_for_selector("#overview")
    assert not page.locator("#privacy").is_visible()
    page.click("#account")
    page.get_by_role("button", name="Choose a saved bot").click()
    page.get_by_role("button", name="Second bot · 8").click()
    assert page.evaluate("calls.find(v=>v.op==='select_bot')") == {"op":"select_bot","bot_id":"8"}
    page.evaluate("""() => {
      const original = bridge.send.bind(bridge);
      bridge.send = input => input.op === 'profiles'
        ? new Promise(resolve => {window.finishProfiles=()=>resolve({profiles:[]})})
        : original(input);
    }""")
    page.click("#account")
    page.get_by_role("button", name="Choose a saved bot").click()
    page.wait_for_function("typeof finishProfiles === 'function'")
    page.keyboard.press("Escape")
    page.evaluate("finishProfiles()")
    assert not page.locator("dialog[open]").count()
    assert page.locator("img").count() == 0
    fits(page)
    page.click("text=New subscription")
    page.get_by_role("combobox", name="Server").select_option("1")
    page.get_by_label("Channel or public thread").select_option("3")
    page.click("text=Find recent conversations")
    page.get_by_label("Destination").select_option("thread")
    tabs = page.get_by_role("tablist")
    preview = page.get_by_role("button", name="Preview")
    origin = [locator.bounding_box()["y"] for locator in (tabs, preview)]
    tabs.get_by_role("tab", name="Filters").click()
    page.get_by_role("textbox",name="Exclude keywords",exact=True).fill("draft\nprivate")
    page.get_by_role("textbox",name="Exclude keywords",exact=True).press("Enter")
    page.get_by_role("group", name="Include senders").get_by_label("Bots").check()
    page.get_by_role("textbox",name="Include role IDs",exact=True).fill("123456789012345678")
    page.get_by_role("textbox",name="Exclude regular expressions",exact=True).fill("^test")
    page.get_by_role("group", name="Include message types").get_by_label("Regular").check()
    page.get_by_role("textbox",name="Include message type numbers",exact=True).fill("19")
    tabs.get_by_role("tab", name="Messages").click()
    page.get_by_label("Post owner ID").fill("234")
    tabs.get_by_role("tab", name="Messages").press("ArrowRight")
    assert tabs.get_by_role("tab", name="Rules", selected=True).count() == 1
    page.get_by_role("button", name="Add rule").click()
    page.get_by_role("combobox", name="When").select_option("message.update")
    page.get_by_label("Text", exact=True).check()
    page.get_by_text("Additional filters", exact=True).click()
    page.get_by_role("tabpanel").get_by_role("textbox", name="Include keywords").fill("release,urgent")
    page.get_by_role("button", name="Add rule").click()
    page.get_by_role("button", name="Move up").last.click()
    tabs.get_by_role("tab", name="Rules").press("ArrowRight")
    assert tabs.get_by_role("tab", name="Advanced", selected=True).count() == 1
    page.get_by_role("combobox", name="Attachments",exact=True).select_option("automatic")
    tabs.get_by_role("tab", name="General").click()
    preview.click()
    assert tabs.get_by_role("tab", name="Advanced", selected=True).count() == 1
    assert page.get_by_label("PNG").evaluate("field => field === document.activeElement")
    page.get_by_label("Plain text").check()
    page.get_by_label("Automatic bytes").fill("4096")
    assert [locator.bounding_box()["y"] for locator in (tabs, preview)] == origin
    assert page.get_by_role("tabpanel").count() == 1
    assert page.locator("dialog").evaluate("dialog => dialog.scrollTop === 0")
    fits(page)
    page.click("text=Preview")
    page.wait_for_selector("text=Approve subscription")
    assert "release,urgent" in page.inner_text("dialog")
    assert not page.locator("dialog pre").count()
    page.get_by_text("Show JSON", exact=True).click()
    page.locator("dialog pre").wait_for()
    assert "include_keywords" in page.inner_text("dialog pre")
    assert not page.evaluate("calls.some(v=>v.op==='apply')")
    page.get_by_role("button", name="Back", exact=True).click()
    assert tabs.get_by_role("tab", name="Advanced", selected=True).count() == 1
    tabs.get_by_role("tab", name="Filters").click()
    assert page.get_by_role("button",name="Remove private").is_visible()
    preview.click()
    fits(page)
    page.click("text=Save stopped")
    spec = page.evaluate("calls.find(v=>v.op==='apply').spec")
    assert spec["channel"] == "3" and spec["conversation"] == "thread"
    assert spec["selection"]["post_owner"] == "234"
    assert spec["config"]["filter"]["exclude_keywords"] == ["draft", "private"]
    assert spec["config"]["filter"]["include_sources"] == ["bot"]
    rules = spec["config"]["rules"]
    assert [r["event"] for r in rules] == ["message.create", "message.update"]
    assert rules[1]["changed_fields_any"] == ["content"]
    assert rules[1]["filter"]["include_keywords"] == ["release,urgent"]
    assert spec["config"]["filter"]["include_role_ids"] == ["123456789012345678"]
    assert spec["config"]["filter"]["include_message_types"] == [0,19]
    assert spec["config"]["filter"]["exclude_patterns"] == ["^test"]
    assert spec["config"]["attachments"] == {"mode":"automatic","automatic_types":["text/plain"],"max_bytes":4096}
    assert not page.evaluate("calls.some(v=>v.op==='start')")
    page.click("text=New subscription")
    page.get_by_label("Discord link").fill("https://discord.com/channels/1/2/6")
    page.get_by_label("Conversation ID or reader alias").fill("reader:sample")
    assert page.get_by_role("combobox", name="Delivery", exact=True).is_disabled()
    page.click("text=Preview")
    page.click("text=Save and start")
    spec = page.evaluate("calls.filter(v=>v.op==='apply').at(-1).spec")
    assert spec["selection"]["message"] == "6" and spec["config"]["delivery"]["mode"] == "on_demand"
    assert page.evaluate("calls.find(v=>v.op==='start')") == {"op":"start", "id":"binding", "version":1}
    page.evaluate("""() => {
      const send = bridge.send.bind(bridge);
      bridge.send = input => input.op === "preview"
        ? new Promise(resolve => {window.finishPreview = () => resolve({spec:input.spec,source:{name:'news'}})})
        : send(input);
    }""")
    page.click("text=New subscription")
    page.get_by_label("Discord link").fill("https://discord.com/channels/1/2/6")
    page.get_by_label("Conversation ID or reader alias").fill("reader:sample")
    page.click("text=Preview")
    page.wait_for_function("typeof finishPreview === 'function'")
    page.keyboard.press("Escape")
    page.evaluate("finishPreview()")
    assert not page.locator("dialog[open]").count()
    page.evaluate("""() => {
      response = {...response, subscriptions:[{pending:12,capacity_warning:true,owned_here:true,
        subscription:{id:"a",version:8,owner:"this",state:"listening",
          spec:{guild:"3",channel:"123456789012345678",conversation:"c".repeat(100),
                selection:{},config:{delivery:{mode:"on_demand",max_pending_messages:5000}}}}}]};
      return refresh();
    }""")
    page.wait_for_selector("text=Stop all")
    assert "No automatic" in page.inner_text("#list")
    page.click("text=Timed collection")
    assert not page.evaluate("calls.some(v=>v.op==='collect')")
    page.locator("dialog button.primary").click()
    assert page.evaluate("calls.find(v=>v.op==='collect')") == {
        "op":"collect","id":"a","version":8,"minutes":60,"max_records":500}
    page.evaluate("""() => {
      response = structuredClone(response);
      response.subscriptions[0].subscription.collection={until:"2030-01-01T00:00:00Z",max_records:500};
      return refresh();
    }""")
    assert "Collecting only" in page.text_content("#list")
    assert not page.get_by_role("button", name="Read pending").count()
    fits(page)
    page.get_by_role("button", name="Stop", exact=True).click()
    page.get_by_role("dialog").get_by_role("button", name="Stop", exact=True).click()
    assert page.evaluate("calls.find(v=>v.op==='stop')") == {"op": "stop", "id": "a", "version": 8}
    page.evaluate("""() => {
      response = structuredClone(response);
      Object.assign(response.subscriptions[0].subscription, {state:"blocked",reason:"backlog_full",collection:null});
      return refresh();
    }""")
    page.wait_for_selector("text=Verify retained messages")
    assert not page.get_by_role("button", name="Start", exact=True).count()
    fits(page)
    page.evaluate("""() => {
      const row = response.subscriptions[0];
      const sub = {...row.subscription,source_name:"release",state:"listening",reason:null};
      response = {...response,subscriptions:[
        {...row,subscription:sub},
        {...row,subscription:{...sub,id:"b",version:2,state:"paused"}},
        {...row,subscription:{...sub,id:"c",state:"stopped"}}
      ]};
      return refresh();
    }""")
    page.get_by_role("button", name="Stop all").click()
    assert not page.evaluate("calls.some(v=>v.op==='stop_all')")
    page.get_by_role("dialog").get_by_role("button", name="Stop all").click()
    assert page.evaluate("calls.find(v=>v.op==='stop_all').items") == [
        {"id":"a","version":8}, {"id":"b","version":2}]
    page.wait_for_selector("#notice")
    assert "1 of 2 failed. #release" in page.inner_text("#notice")
    assert "version conflict" in page.inner_text("#notice")
    fits(page)


def embedded(page):
    page.set_content("<iframe style='width:100%;height:650px;border:0'></iframe>")
    page.evaluate("""() => {
      window.commands = [];
      window.state = {status:"ok",bot:"Sample",subscriptions:[],connection:"configured"};
      window.addEventListener("message", e => {
        const {id, method, params} = e.data;
        if (id === "probe" && !method) {
          window.probe = e.data.result;
          return;
        }
        if (!id) return;
        let result;
        if (method === "ui/initialize") {
          window.appInfo = params.appInfo;
          result = {protocolVersion:params.protocolVersion, hostContext:{theme:"dark"}};
        } else if (method === "tools/call") {
          commands.push(params.arguments.op);
          if (params.arguments.op === "stop") {
            state.subscriptions[0].subscription.state = "stopped";
            state.subscriptions[0].subscription.version++;
          }
          const events = [
            {type:"message.update",message:{id:"42",content:"<img src=x>"}},
            {type:"message.delete",message:{id:"43",channel_id:"3"}},
            {type:"subscription.retract",message:{id:"44",channel_id:"3"}}
          ];
          result = {structuredContent: params.arguments.op === "status" ? state :
            params.arguments.op === "read" ? {batch:{events},receipt:{id:"sample"}} : {status:"ok",window:"opening"}};
        }
        e.source.postMessage({jsonrpc:"2.0",id,result},"*");
      });
    }""")
    frame = page.frames[1]
    frame.set_content(document("mcp-apps"))
    frame.wait_for_selector("#controls button")
    assert page.evaluate("window.appInfo") == {"name": "GuildRelay", "version": version}
    assert frame.evaluate("document.documentElement.style.colorScheme") == "dark"
    assert frame.locator("#account").is_hidden()
    assert page.evaluate("commands") == ["status"]
    page.evaluate("""document.querySelector('iframe').contentWindow.postMessage(
      {jsonrpc:'2.0',id:'probe',method:'ping'},'*')""")
    page.wait_for_function("window.probe !== undefined")
    assert page.evaluate("window.probe") == {}
    assert not frame.get_by_role("button", name="Open locally").count()
    frame.get_by_role("button", name="New subscription").click()
    frame.wait_for_selector("text=Destination · This conversation")
    assert not frame.get_by_label("Conversation link or ID").count()
    assert page.evaluate("commands") == ["status"]
    frame.click("#close")
    fits(frame)
    page.evaluate("""() => {
      state.subscriptions = [{owned_here:true,pending:0,subscription:{
        owner:"test",id:"a",version:12,state:"listening",source_name:"customer-feedback",
        spec:{guild:"2",channel:"3",conversation:"analysis",config:{delivery:{mode:"batch",interval_seconds:60}}}
      }}];
    }""")
    frame.evaluate("refresh()")
    assert "Every 60s" in frame.inner_text("#list")
    assert "Owned by this agent" in frame.inner_text("#list")
    frame.get_by_role("button", name="Read pending").click()
    frame.get_by_text("Edited", exact=True).wait_for()
    for title, number in [("Deleted", "43"), ("No longer included", "44")]:
        entry = frame.locator(".messages .route").filter(has_text=title)
        assert "Message " + number in entry.inner_text()
    assert "<img src=x>" in frame.inner_text("dialog")
    assert not frame.locator("dialog img").count()
    frame.get_by_role("button", name="Mark this batch read").click()
    assert "Mark 3 updates as read?" in frame.inner_text("dialog")
    frame.get_by_role("button", name="Cancel").click()
    assert "ack" not in page.evaluate("commands")
    assert not frame.get_by_role("button", name="Stop all").count()
    fits(frame)
    page.evaluate("state.subscriptions[0].subscription.spec.config.delivery.interval_seconds=600")
    frame.evaluate("refresh()")
    assert "Every 600s" in frame.inner_text("#list")
    frame.get_by_role("button", name="Stop", exact=True).click()
    frame.get_by_role("button", name="Start", exact=True).wait_for()
    assert frame.get_by_role("button", name="Edit subscription").count()
    frame.get_by_role("button", name="Edit subscription").click()
    frame.get_by_role("tab", name="Filters").click()
    frame.get_by_role("textbox",name="Include keywords",exact=True).fill("keep this draft")
    frame.get_by_role("tab", name="Advanced").click()
    frame.get_by_role("tab", name="Advanced").press("Home")
    assert frame.get_by_role("tab", name="General", selected=True).count() == 1
    assert "customer-feedback" in frame.get_by_role("tabpanel").inner_text()
    frame.get_by_role("tab", name="Filters").click()
    assert frame.get_by_role("textbox",name="Include keywords",exact=True).input_value() == "keep this draft"
    frame.get_by_role("button", name="Cancel").click()
    assert "apply" not in page.evaluate("commands")
    page.evaluate("""() => {
      Object.assign(state.subscriptions[0].subscription,{state:"blocked",reason:"delivery_not_confirmed"});
      state.subscriptions[0].subscription.in_flight = {id:"uncertain"};
    }""")
    frame.evaluate("refresh()")
    assert "delivery not confirmed" in frame.inner_text("#list")
    assert not frame.get_by_role("button", name="Start", exact=True).count()
    fits(frame)
    page.evaluate("window.state={status:'needs_user_action',reason:'missing_host_identity'}")
    frame.evaluate("refresh()")
    assert frame.inner_text("#setupTitle") == "Select a conversation"
    assert frame.locator("input[type=password]").count() == 0
    fits(frame)


def sidebar(page):
    page.set_content("<iframe style='width:100%;height:650px;border:0'></iframe>")
    page.evaluate("""() => {
      window.calls = [];
      window.addEventListener("message", event => {
        const {id,method,params} = event.data;
        if (method === "ui/notifications/initialized") {
          window.launch = () => event.source.postMessage({jsonrpc:"2.0",method:"ui/notifications/tool-result",
            params:{structuredContent:{view:"embedded",status:"ok"}}},"*");
        }
        if (!id) return;
        let result = {protocolVersion:params.protocolVersion};
        if (method === "tools/call") {
          const input = params.arguments;
          calls.push(params);
          const row = {channel:"4",guild:"3",destination:"dest",source_name:window.nextTitle || "News",state:"stopped",
            listener:"inactive",last_delivery:"2026-12-16T21:20:11.211Z",
            id:"saved",version:3,mode:"batch",interval_seconds:60,pending:1};
          const data = {status:"ok"};
          const paused = {...row, id:"second", source_name:"Posts", destination:"other", state:"paused"};
          if (input.op==="status") Object.assign(data,{bot:"Sample", subscriptions:[row,paused,
            ...Array.from({length:window.extra || 0},(_,i) => ({...row,id:"row"+i,source_name:"Project-"+i,
              destination:"conversation-"+i,interval_seconds:100+i}))],
            hosts:[{prefix:"",name:"Codex",automatic:true,discovery:true}]});
          if (input.op==="source") Object.assign(data,{guild:"3",channel:"4"});
          if (input.action==="details") data.spec={guild:"3",channel:"4",conversation:"dest",task:"Original",
            config:{version:1,delivery:{mode:"batch",interval_seconds:60},
              rules:[{event:"message.update",mode:"immediate",busy_policy:"steer",changed_fields_any:["content"],
                filter:{include_keywords:["release,urgent"]}}]}};
          if (input.op==="preview") Object.assign(data,{spec:input.spec,status:"preview"});
          if (input.op==="preview" && input.spec.conversation==="reader:sample")
            Object.assign(data,{status:"error",reason:"invalid_or_unsupported_target"});
          if (input.op==="apply") data.status="approved";
          result = {structuredContent:data};
        }
        event.source.postMessage({jsonrpc:"2.0",id,result},"*");
      });
    }""")
    frame = page.frames[1]
    frame.set_content(document("mcp-apps", "global"))
    page.wait_for_function("typeof launch === 'function'")
    assert not page.evaluate("calls")
    page.evaluate("launch()")
    frame.wait_for_selector("text=#News")
    assert frame.locator("article").count() == 2
    assert "Request access" not in frame.inner_text("body")
    assert "End access" not in frame.inner_text("body")
    assert not frame.get_by_role("button", name="Read pending").count()
    # A failed first paint must not cache data that never reached the page.
    frame.evaluate("""() => {
      const original = deliveryPanel;
      deliveryPanel = row => {
        deliveryPanel = original;
        throw new Error("Interrupted render");
      };
    }""")
    page.evaluate("window.nextTitle = 'Updates'")
    frame.evaluate("refresh()")
    assert frame.inner_text("#notice") == "Interrupted render"
    assert "#News" in frame.inner_text("#list")
    frame.evaluate("refresh()")
    assert frame.locator("#notice").is_hidden()
    assert "#Updates" in frame.inner_text("#list")
    frame.evaluate("document.getElementById('list').replaceChildren()")
    frame.evaluate("refresh()")
    assert frame.locator("article").count() == 2
    assert "Last delivery" in frame.inner_text("#list")
    for index, destination in [(0, "dest"), (1, "other"), (0, "dest")]:
        frame.locator("article").nth(index).get_by_role("button").click()
        frame.get_by_role("button", name="Details").click()
        dialog = frame.get_by_role("dialog", name="Subscription details")
        assert dialog.is_visible()
        assert dialog.get_by_text(destination, exact=True).is_visible()
        assert ("Stop monitoring before editing" in dialog.inner_text()) == (index == 1)
        fits(frame)
        frame.click("#close")
    assert frame.locator("article").first.get_by_role("button", name="#Updates", pressed=True).count() == 1
    for title in ("Start", "Resume", "Clear local data", "Remove subscription"):
        frame.locator("article").nth(1 if title == "Resume" else 0).get_by_role("button").click()
        frame.get_by_role("button", name=title, exact=True).click()
        frame.locator("dialog").get_by_role("button", name=title, exact=True).wait_for()
        assert ("other" if title == "Resume" else "dest") in frame.locator("dialog").inner_text()
        frame.click("#close")
    assert all(c["arguments"]["op"] == "status" for c in page.evaluate("calls"))
    frame.get_by_role("button", name="Stop all").click()
    frame.locator("dialog").get_by_role("button", name="Stop all").click()
    frame.wait_for_selector("dialog", state="hidden")
    batch = next(c["arguments"] for c in page.evaluate("calls") if c["arguments"].get("action") == "control")
    assert batch["items"] == [{"id": "second", "version": 3}]
    assert "all" not in batch
    page.evaluate("window.extra=10")
    frame.evaluate("refresh()")
    panel = frame.locator("#delivery")
    if page.viewport_size["width"] >= 940:
        panel.evaluate("element => element.scrollTop = element.scrollHeight")
        assert panel.evaluate("element => element.scrollTop") > 0
        page.evaluate("window.nextTitle = 'Release notes'")
        frame.evaluate("refresh()")
        assert "#Release notes" in panel.inner_text()
        assert panel.evaluate("element => element.scrollTop") > 0
    frame.get_by_role("button", name="#Project-8").click()
    assert panel.evaluate("element => element.scrollTop") == 0
    assert panel.count() == 1 and "conversation-8" in panel.inner_text()
    assert "Every 108s" in panel.inner_text()
    assert panel.evaluate("""element => matchMedia('(max-width:720px)').matches
      ? element.previousElementSibling.matches('.chosen')
      : element.getBoundingClientRect().top >= 0 && element.getBoundingClientRect().top < innerHeight""")
    frame.get_by_role("button", name="Remove subscription").click()
    assert "conversation-8" in frame.locator("dialog").inner_text()
    frame.get_by_role("button", name="Cancel").click()
    page.evaluate("window.extra=0")
    frame.evaluate("refresh()")
    assert "To dest" in panel.inner_text()
    fits(frame)
    frame.get_by_role("button", name="View settings").click()
    frame.get_by_role("button", name="New from these settings").click()
    assert frame.get_by_label("Discord link").input_value() == ""
    assert frame.get_by_label("Conversation link or ID").input_value() == ""
    assert frame.get_by_label("Instructions for the agent").input_value() == "Original"
    frame.get_by_role("button", name="Cancel").click()
    frame.get_by_role("button", name="Edit subscription").click()
    frame.get_by_label("Instructions for the agent").fill("Only outages")
    frame.get_by_role("button", name="Preview").click()
    frame.get_by_role("heading", name="Changes", exact=True).wait_for()
    assert "Previously · Original" in frame.inner_text("dialog")
    assert "Only outages" in frame.inner_text("dialog")
    draft = page.evaluate("calls.filter(c => c.arguments.op === 'preview').at(-1).arguments")
    assert draft["item"] == {"id":"saved","version":3}
    assert draft["spec"]["config"]["rules"][0]["filter"]["include_keywords"] == ["release,urgent"]
    frame.click("#close")
    frame.evaluate("""() => {
      const send = bridge.send.bind(bridge);
      bridge.send = input => {
        if (input.action === 'details') return new Promise(resolve => {
          window.finishSettings = () => resolve({status:"ok",spec:{}});
        });
        if (input.op === "guilds") return Promise.resolve({guilds:window.servers});
        if (input.op === "channels") return Promise.resolve({channels:[{id:"4",name:"News"}]});
        if (input.op === "threads") return Promise.resolve({threads:[]});
        return send(input);
      };
      window.servers = [{id:"3",name:"Sample"}];
    }""")
    frame.get_by_role("button", name="View settings").click()
    frame.get_by_role("button", name="New subscription").click()
    frame.evaluate("finishSettings()")
    frame.get_by_role("button", name="Choose server and channel").click()
    server = frame.get_by_role("combobox", name="Server")
    channel = frame.get_by_label("Channel or public thread")
    server.select_option("3")
    channel.select_option("4")
    frame.get_by_role("button", name="Choose server and channel").click()
    assert server.input_value() == "3" and channel.input_value() == "4"
    frame.evaluate("window.servers=[]")
    frame.get_by_role("button", name="Choose server and channel").click()
    assert not channel.input_value() and channel.is_disabled()
    frame.get_by_label("Discord link").fill("https://discord.com/channels/3/4")
    frame.get_by_label("Conversation link or ID").fill("reader:sample")
    frame.click("text=Preview")
    frame.locator("#error").filter(has_text="supported by this host").wait_for()
    frame.get_by_label("Conversation link or ID").fill("codex://threads/target")
    frame.click("text=Preview")
    frame.click("text=Save and start")
    frame.wait_for_selector("dialog", state="hidden")
    calls = page.evaluate("calls")
    assert all(call["name"] == "guild_relay_manager" for call in calls)
    view_ids = {call["arguments"]["view_id"] for call in calls}
    assert len(view_ids) == 1 and len(view_ids.pop()) == 32
    saved = next(c["arguments"] for c in calls if c["arguments"]["op"] == "apply")
    assert saved["start"] and saved["spec"]["conversation"] == "codex://threads/target"
    assert saved["spec"]["config"]["delivery"]["mode"] == "batch"
    assert all(c["arguments"]["op"] not in {"open_local", "guilds", "read", "start"} for c in calls)
    assert not any(c["arguments"].get("action") in {"authorize", "revoke"} for c in calls)
    fits(frame)


def failed_handshake(page):
    page.set_content("<iframe></iframe>")
    page.evaluate("""() => {
      window.calls = [];
      window.addEventListener("message", e => {
        calls.push(e.data.method);
        e.source.postMessage({jsonrpc:"2.0",id:e.data.id,result:{protocolVersion:"unknown"}},"*");
      });
    }""")
    frame = page.frames[1]
    frame.set_content(document("mcp-apps"))
    frame.wait_for_selector("#notice")
    assert "guild-relay panel" in frame.inner_text("#notice")
    assert page.evaluate("calls") == ["ui/initialize"]


def credentials(page):
    page.evaluate("window.ipc = {postMessage: s => window.captured = JSON.parse(s)}")
    page.set_content(asset("credentials.html").replace("/* styles */", asset("styles.css")))
    page.fill("[type=password]", "synthetic")
    page.click("button")
    assert page.input_value("[type=password]") == ""
    assert page.evaluate("captured") == {"token": "synthetic", "save": False}
    fits(page)


if __name__ == "__main__":
    errors = []
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=os.getenv("GUILD_RELAY_TEST_BROWSER"))
        for width, theme in [(320, "dark"), (940, "light")]:
            for scenario in (local, credentials, embedded, sidebar, failed_handshake):
                page = browser.new_page(viewport={"width": width, "height": 720}, color_scheme=theme)
                page.set_default_timeout(4000)
                page.on("pageerror", lambda error: errors.append(str(error)))
                scenario(page)
                page.close()
        browser.close()
    assert not errors, errors
    print("Panel scenarios passed at 320 and 940 pixels.")
