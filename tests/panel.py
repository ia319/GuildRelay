"""Exercise the same bundled assets with synthetic transports in Chromium."""
import os
from pathlib import Path
from playwright.sync_api import sync_playwright

ui = Path(__file__).resolve().parents[1] / "ui"


def asset(name):
    return (ui / name).read_text(encoding="utf-8")


def document(bridge):
    return (asset("index.html")
            .replace("/* styles */", asset("styles.css"))
            .replace("/* bridge */", asset(f"bridges/{bridge}.js"))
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
        const reply = input.op === 'status' ? response : {status:'cancelled'};
        queueMicrotask(() => bridge.receive(id,reply));
      }};
    }""")
    page.set_content(document("webview"))
    page.wait_for_selector("#connect")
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
      response = {bot:'<img src=x onerror=fail()>',connection:'configured',subscriptions:[]};
      return refresh();
    }""")
    page.wait_for_selector("#overview")
    assert not page.locator("#privacy").is_visible()
    assert page.locator("img").count() == 0
    fits(page)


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
            for scenario in (local, credentials):
                page = browser.new_page(viewport={"width": width, "height": 720}, color_scheme=theme)
                page.set_default_timeout(4000)
                page.on("pageerror", lambda error: errors.append(str(error)))
                scenario(page)
                page.close()
        browser.close()
    assert not errors, errors
    print("Panel scenarios passed at 320 and 940 pixels.")
