"""Exercise the real LuCI template in Chromium with in-memory responses, no router required."""
from html import escape
from pathlib import Path
import os
import re
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

FILES = Path(__file__).resolve().parents[2] / "drcom/files"
SAMPLE = (FILES / "etc/drcom.conf").read_text(encoding="utf-8") + "# <>& </textarea>\n"


def render():
    template = (FILES / "usr/lib/lua/luci/view/drcom/form.htm").read_text(encoding="utf-8")
    values = dict(status_url="/status", service_url="/service", logs_url="/logs", token="demo",
                  conf=SAMPLE, conf_path="/etc/drcom.conf", logs="", log_path="/tmp/drcom.log")
    template = re.sub(r"<% if message then %>.*?<% end %>", "", template, flags=re.S)
    template = template.replace("<%+header%>", '<!doctype html><meta charset="utf-8"><body>')
    template = template.replace("<%+footer%>", "</body>")
    for key, value in values.items():
        template = template.replace(f"<%=pcdata({key})%>", escape(value))
    assert "<%" not in template
    return template


def exercise(browser, html, width, mode):
    page = browser.new_page(viewport={"width": width, "height": 860}, color_scheme=mode,
                            locale="zh-CN", reduced_motion="reduce", has_touch=width < 600)
    errors, actions, saved = [], [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.on("dialog", lambda dialog: dialog.accept())
    data = dict(enabled=True, running=True, pid="892", updated_at="2026-01-02 10:20:30",
                config=dict(valid=True, parsed_keys=16, non_empty_lines=16), errors=[],
                network=dict(configured_server="10.100.61.3", challenge_code="authenticated",
                             port_mode="listening", bind_port=61440, interface="eth1",
                             route_source_ip="172.18.0.100", configured_host_ip="172.18.0.100",
                             route_line="10.100.61.3 via 172.18.0.1 dev eth1 src 172.18.0.100"))
    logs = dict(logs="Keepalive in loop.\n<em>literal text</em>", log_source="/tmp/drcom.log", errors=[])

    def route(handler):
        req = handler.request
        path = urlsplit(req.url).path
        if path == "/":
            if req.method == "POST":
                saved.append(parse_qs(req.post_data))
            handler.fulfill(body=html, content_type="text/html; charset=utf-8")
        elif path == "/status":
            assert "logs=1" in req.url
            handler.fulfill(json=data if width == 320 else {**data, **logs})
        elif path == "/logs":
            handler.fulfill(json=logs)
        elif path == "/service":
            fields = parse_qs(req.post_data)
            assert fields["token"] == ["demo"]
            actions.append(fields["action"][0])
            if actions[-1] in ("enable", "disable"):
                data["enabled"] = actions[-1] == "enable"
            handler.fulfill(json=dict(ok=True, status=data))
        else:
            handler.abort()

    page.route("**/*", route)
    page.goto("http://luci.test/")
    el = page.locator
    expect(el("#jludrcom-log-output")).to_contain_text("<em>literal text</em>")
    assert el("#conf").input_value() == SAMPLE
    expect(el("#jl-panel-overview")).to_be_visible()
    expect(el("#jludrcom-network-server")).to_have_text("10.100.61.3")
    el("#jl-tab-overview").press("ArrowRight")
    expect(el("#jl-panel-config")).to_be_visible()
    syntax = el("#jludrcom-syntax")
    expect(syntax).to_be_visible()
    assert "your_password" not in syntax.text_content()
    assert not syntax.locator("textarea").count()
    for lang in ("zh-CN", "en"):
        el("#jludrcom-language").select_option(lang)
        assert page.evaluate("document.documentElement.scrollWidth <= window.innerWidth"), (width, lang)
    el("#jl-tab-overview").click()
    switch = el("#jludrcom-toggle-autostart")
    switch.press("Space")
    expect(switch).to_have_attribute("aria-checked", "false")
    el("[data-service-action=restart]").click()
    expect(el("#jludrcom-refresh-all")).to_have_attribute("aria-disabled", "false")
    assert actions == ["disable", "restart"]
    el("#jl-tab-config").click()
    draft = SAMPLE + ("# draft\n" * 120)
    el("#conf").fill(draft)
    expect(syntax).to_be_hidden()
    el("#conf").press("Control+End")
    el("#conf").blur()
    expect(syntax).to_be_visible()
    assert len(el("#jludrcom-editor-gutter").text_content().splitlines()) == draft.count("\n") + 1
    page.wait_for_function("""() => {
        const [source, numbers, text] = ['conf','jludrcom-editor-gutter','jludrcom-syntax']
            .map(id => document.getElementById(id));
        return source.scrollTop > 0 && Math.abs(numbers.scrollTop - source.scrollTop) <= 1 &&
               Math.abs(text.scrollTop - source.scrollTop) <= 1;
    }""", timeout=3000)
    position = el("#conf").evaluate("e => e.scrollTop")
    el("#jl-tab-logs").click()
    expect(el("#jludrcom-log-output")).to_be_visible()
    el("#jl-tab-overview").click()
    data["network"].update(challenge_code="idle", challenge_line="<<< Login failed >>> MAC address does not match.")
    el("#jludrcom-refresh-all").click()
    expect(el("#jludrcom-headline-detail")).to_contain_text("MAC")
    el("#jl-tab-config").click()
    assert el("#conf").evaluate("e => e.scrollTop") == position
    assert el("#conf").input_value() == draft
    with page.expect_navigation():
        el("#jludrcom-save").click()
    assert saved == [dict(token=["demo"], service_action=["save_restart"], conf=[draft.replace("\n", "\r\n")])]
    assert not errors, errors
    page.close()
    print(width, mode, "OK")


if __name__ == "__main__":
    with sync_playwright() as pw:
        chromium = pw.chromium.launch(executable_path=os.getenv("CHROMIUM_PATH"))
        html = render()
        for size, theme in ((1280, "light"), (768, "dark"), (390, "dark"), (320, "light")):
            exercise(chromium, html, size, theme)
        chromium.close()
