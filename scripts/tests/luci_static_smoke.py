#!/usr/bin/env python3
"""Static checks for the LuCI page and the contracts it shares with the controller."""
from __future__ import annotations

import pathlib
import re
from html.parser import HTMLParser

VOID_TAGS = {"br", "hr", "img", "input", "link", "meta"}
REFERENCE_ATTRIBUTES = ("for", "aria-labelledby", "aria-describedby")
SCRIPT_OPEN = '<script type="text/javascript">'


def check(condition: object, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def assert_contains(text: str, expected: str) -> None:
    check(expected in text, f"missing expected text: {expected!r}")


def assert_not_contains(text: str, unexpected: str) -> None:
    check(unexpected not in text, f"unexpected text present: {unexpected!r}")


class Page(HTMLParser):
    """Collects ids, references and translatable text, and checks tag nesting."""

    def __init__(self) -> None:
        super().__init__()
        self.stack: list[list] = []
        self.elements: list[tuple[str, dict]] = []
        self.ids: list[str] = []
        self.references: list[str] = []
        self.translated: list[tuple[str, str]] = []

    def handle_starttag(self, tag: str, attrs: list) -> None:
        values = dict(attrs)
        self.elements.append((tag, values))
        if values.get("id"):
            self.ids.append(values["id"])
        for name in REFERENCE_ATTRIBUTES:
            self.references.extend((values.get(name) or "").split())
        if "data-i18n-label" in values:
            self.translated.append((values["data-i18n-label"], values.get("aria-label") or ""))
        if tag not in VOID_TAGS:
            self.stack.append([tag, values.get("data-i18n"), ""])

    def handle_endtag(self, tag: str) -> None:
        if tag in VOID_TAGS:
            return
        check(self.stack and self.stack[-1][0] == tag, f"mismatched </{tag}> at line {self.getpos()[0]}")
        _, key, text = self.stack.pop()
        if key:
            self.translated.append((key, text.strip()))

    def handle_data(self, data: str) -> None:
        if self.stack:
            self.stack[-1][2] += data

    def has(self, tag: str, **expected: str) -> bool:
        wanted = {name.rstrip("_").replace("_", "-"): value for name, value in expected.items()}
        return any(
            tag == name and all(values.get(key) == value for key, value in wanted.items())
            for name, values in self.elements
        )


def parse_text_table(script: str) -> dict[str, tuple[str, str]]:
    string = r"'((?:[^'\\\n]|\\.)*)'"
    pattern = re.compile(rf"^\t\t(?:'([\w.]+)'|(\w+)): \[{string}, {string}\],?$", re.M)
    start = script.index("\tvar TEXT = {")
    block = script[start:script.index("\n\t};", start)]
    entries = pattern.findall(block)
    check(len(entries) == len(re.findall(r"^\t\t\S", block, re.M)), "could not parse every translation")
    table: dict[str, tuple[str, str]] = {}
    for quoted, bare, english, chinese in entries:
        key = quoted or bare
        check(key not in table, f"duplicate translation key: {key}")
        check(english.strip() and chinese.strip(), f"empty translation: {key}")
        check(
            sorted(re.findall(r"\{\w+\}", english)) == sorted(re.findall(r"\{\w+\}", chinese)),
            f"placeholders differ between languages: {key}",
        )
        table[key] = (english.replace("\\'", "'"), chinese.replace("\\'", "'"))
    return table


def check_template(view: str, controller: str, page: Page) -> None:
    check(view.startswith("<%+header%>"), "page must start with the LuCI header")
    check(view.rstrip().endswith("<%+footer%>"), "page must end with the LuCI footer")

    expressions = re.findall(r"<%=(.*?)%>", view, re.S)
    for expression in expressions:
        check(expression.strip().startswith("pcdata("), f"unescaped template output: {expression}")
    used = " ".join(expressions)
    render_call = controller[controller.index('tpl.render("drcom/form"'):]
    for name in ("token", "conf", "message", "message_key", "message_type", "logs",
                 "status_url", "logs_url", "service_url", "log_path", "conf_path"):
        check(re.search(rf"\b{name} = ", render_call), f"controller does not pass {name}")
        check(re.search(rf"\b{name}\b", used), f"page does not use {name}")

    check(page.has("form", method="post", action=""), "configuration form must post to this page")
    check(page.has("input", type="hidden", name="token"), "form must send the request token")
    check(page.has("textarea", id="conf", name="conf"), "form must send conf")
    check(
        page.has("button", type="submit", name="service_action", value="save_restart"),
        "save button must send service_action=save_restart",
    )
    # HTML drops the first newline in a textarea, so the template has to supply one.
    check(re.search(r"<textarea[^>]*>\r?\n<%=pcdata\(conf\)%></textarea>", view), "conf must round-trip unchanged")


def check_markup(page: Page, script: str) -> None:
    check(not page.stack, f"unclosed tags: {[entry[0] for entry in page.stack]}")
    check(len(page.ids) == len(set(page.ids)), "duplicate ids")
    ids = set(page.ids)
    for reference in page.references:
        check(reference in ids, f"reference to missing id: {reference}")
    for name in re.findall(r"\bbyId\('([\w-]+)'\)", script):
        check(name in ids, f"script uses missing id: {name}")
    for name in re.findall(r"\bsetRow\('([\w-]+)'", script):
        check(f"jludrcom-{name}" in ids, f"script fills missing row: {name}")

    check(page.has("select", id="jludrcom-language"), "language selector missing")
    check(page.has("option", value="en") and page.has("option", value="zh-CN"), "language options missing")
    check(page.has("button", id="jludrcom-toggle-autostart", role="switch"), "autostart must be a switch")
    check(page.has("p", id="jludrcom-feedback", role="status"), "feedback must be announced")
    check(page.has("pre", id="jludrcom-log-output", tabindex="0"), "log must be scrollable by keyboard")


def check_actions(page: Page, script: str, controller: str, text: dict) -> None:
    allowed = re.search(r"local allowed = \{(.*?)\}", controller, re.S)
    check(allowed, "controller action list not found")
    actions = set(re.findall(r"(\w+) = true", allowed.group(1)))
    check(actions == {"start", "stop", "restart", "enable", "disable"}, f"unexpected actions: {actions}")
    for action in actions:
        check(f"action_{action}" in text, f"no progress text for action: {action}")
    for action in ("start", "stop", "restart"):
        check(page.has("button", type="button", data_service_action=action), f"no button for action: {action}")
    assert_contains(script, "runAction(snapshot.enabled ? 'disable' : 'enable')")
    assert_contains(script, "'token=' + encodeURIComponent(")
    assert_contains(script, "'&action=' + encodeURIComponent(action)")


def check_text(page: Page, script: str, controller: str, init: str, client: str, text: dict) -> None:
    for key, english in page.translated:
        check(key in text, f"markup uses unknown text key: {key}")
        check(text[key][0] == english, f"markup and script text differ: {key}")

    used = set(re.findall(r"\bt\('([\w.]+)'\s*[,)]", script))
    used.update(re.findall(r"\bsetFeedback\('([\w.]+)',", script))
    for name in re.findall(r"\boutcome\('\w+', '(\w+)'\)", script) + re.findall(r"\['(?:ok|busy|warn)', '(\w+)'\]", script):
        used.update((f"summary.{name}", f"summary.{name}.hint"))
    check(used, "no text keys found in script")

    # Everything the controller can report must be available in both languages.
    used.update(re.findall(r'localized_message\("([\w.]+)", "', controller))
    used.update(f"challenge.{code}" for code in re.findall(r'\bcode = "(\w+)"', controller))
    used.update(f"port.{mode}" for mode in ("free", "listening", "blocked"))
    for key in sorted(used):
        check(key in text, f"missing translation: {key}")

    english_texts = {english for english, _ in text.values()}
    issue_pattern = re.compile(
        r'append_issue\(issues, seen, "(\w+)", (?:nil|"([\w.]+)"), "([^"]+)", .+?, (?:nil|"([\w.]+)"), "([^"]+)"\)$', re.M
    )
    issues = issue_pattern.findall(controller)
    check(len(issues) == controller.count("append_issue(issues, seen, \""), "could not parse every controller issue")
    for severity, title_key, title, hint_key, hint in issues:
        check(f"severity.{severity}" in text, f"missing severity text: {severity}")
        for key, fallback in ((title_key, title), (hint_key, hint)):
            check(key in text if key else fallback in english_texts, f"issue text has no translation: {key or fallback}")

    # These arrive as plain English, so the page can only translate exact matches.
    for key, english in re.findall(r'localized_message\("(config\.[\w.]+)", "([^"]+)"\)', controller):
        check(text[key][0] == english, f"configuration warning text differs: {key}")
    for english in re.findall(r'write_port_state "\w+" "([^"$]+)"', init):
        check(english in english_texts, f"port recovery text has no translation: {english}")
    classified = re.findall(r'line:match\("([^"]+)"\)', controller)
    reasons = re.findall(r'(?:Some\(\w+\)|_) => "([^"]+)"', client)
    check(reasons, "no login rejection reasons found in client")
    for reason in reasons:
        check(
            reason in english_texts or any(pattern in reason for pattern in classified),
            f"login rejection has no translation: {reason}",
        )


def check_parser_errors(script: str, controller: str, parser: str, text: dict) -> None:
    patterns = re.findall(r"^\t\t\[/(.+)/, '(parser\.\w+)'\]", script, re.M)
    # Reported message, the source that reports it, a fragment that must still be there, and the text key.
    messages = (
        ("Invalid config syntax on line 3", parser, "Invalid config syntax on line {}", "syntax"),
        ("Unknown key on line 3", parser, "Unknown key on line {n}", "unknownKey"),
        ("Invalid mac on line 3", parser, "Invalid {} on line {n}", "invalid"),
        ("Invalid profile", parser, '"Invalid profile"', "profile"),
        ("Missing server", parser, '"Missing "', "missing"),
        ("username must be 1..35 bytes", parser, "username must be 1..35 bytes", "username"),
        ("password must be 1..16 bytes for this template", parser, "password must be 1..{max_password} bytes", "password"),
        ("host_name exceeds 32 bytes or host_os exceeds 128 bytes", parser, "host_name exceeds 32 bytes", "host"),
        ("Set profile or both AUTH_VERSION and KEEP_ALIVE_VERSION", parser, "Set profile or both", "version"),
        ("Configuration exceeds 64 KiB.", controller, "Configuration exceeds 64 KiB.", "size"),
        ("Configuration check failed.", controller, "Configuration check failed.", "failed"),
        ("Cannot safely save configuration.", controller, "Cannot safely save configuration.", "save"),
    )
    for message, source, fragment, name in messages:
        assert_contains(source, fragment)
        match = next(((re.search(p, message), key) for p, key in patterns if re.search(p, message)), None)
        check(match and match[1] == f"parser.{name}", f"parser error is not recognized: {message}")
        placeholders = set(re.findall(r"\{(\d)\}", text[match[1]][0]))
        groups = {str(index + 1) for index in range(len(match[0].groups()))}
        check(placeholders == groups, f"placeholders do not fit the pattern: {match[1]}")
    for _, key in patterns:
        check(key in text, f"missing translation: {key}")

    # A rejected save comes back without a message key and with the unsaved text in the editor.
    assert_contains(controller, "message = err")
    assert_contains(script, "return rejected || conf.value !== conf.defaultValue;")


def check_json_fields(script: str, controller: str) -> None:
    code = re.sub(r"'(?:[^'\\\n]|\\.)*'", "''", script)
    for variable in ("snapshot", "network", "config", "logs"):
        fields = set(re.findall(rf"\b{variable}\.(\w+)", code))
        check(fields, f"script reads no fields from {variable}")
        for field in fields:
            check(re.search(rf"\b{field} = ", controller), f"controller does not provide {variable}.{field}")


def check_polling(script: str) -> None:
    assert_contains(script, "xhr.timeout = timeout;")
    assert_contains(script, "xhr.onerror = xhr.ontimeout")
    assert_contains(script, "pollXhr.abort()")
    assert_contains(script, "document.hidden")
    assert_contains(script, "'visibilitychange'")
    assert_contains(script, "POLL_MAX_INTERVAL)")


def tokens(css: str, selector: str) -> dict[str, str]:
    start = css.index(selector + " {")
    block = css[start:css.index("}", start)]
    return dict(re.findall(r"--jl-([\w-]+): ([^;]+);", block))


def contrast(first: str, second: str) -> float:
    def luminance(color: str) -> float:
        channels = [int(color[index:index + 2], 16) / 255 for index in (1, 3, 5)]
        linear = [value / 12.92 if value <= 0.04045 else ((value + 0.055) / 1.055) ** 2.4 for value in channels]
        return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]

    lighter, darker = sorted((luminance(first), luminance(second)), reverse=True)
    return (lighter + 0.05) / (darker + 0.05)


def check_styles(css: str) -> None:
    light = tokens(css, "\t.jludrcom-page")
    dark = tokens(css, ':root:not([data-darkmode="false"]) .jludrcom-page')
    pinned = tokens(css, ':root[data-darkmode="true"] .jludrcom-page')
    check(dark == pinned, "system dark and theme dark colors differ")

    for name, theme in (("light", light), ("dark", {**light, **dark})):
        pairs = [
            (theme[color], theme[surface])
            for color in ("text", "muted", "accent-text", "danger", "ok", "warn", "info")
            for surface in ("bg", "group", "side")
        ]
        pairs += [(theme[color], theme["fill"]) for color in ("text", "muted", "danger")]
        pairs += [(theme["on-ink"], theme["ink"]), (theme["on-ink"], theme["ink-hover"])]
        for foreground, background in pairs:
            ratio = contrast(foreground, background)
            check(ratio >= 4.5, f"{name}: {foreground} on {background} is {ratio:.2f}:1, below WCAG AA")

    # Nothing may leak into the surrounding LuCI theme.
    rules = re.sub(r"/\*.*?\*/", "", css[css.index(">") + 1:], flags=re.S)
    for selectors in re.findall(r"([^{}]+)\{", rules):
        for selector in selectors.split(","):
            check(selector.strip().startswith("@media") or ".jludrcom-page" in selector,
                  f"selector is not limited to the page: {selector.strip()}")
    # The click handler reads the action from the event target, which must be the button and not its icon.
    check(re.search(r"\.jl-button > \*[^{}]*\{ pointer-events: none; \}", css), "button icons must not catch clicks")

    assert_contains(css, "@media (prefers-color-scheme: dark)")
    assert_contains(css, "@media (max-width: 600px)")
    assert_contains(css, ":focus-visible")
    motion = css.index("@media (prefers-reduced-motion: no-preference)")
    check("transition" not in css[:motion] and "animation" not in css, "motion must respect prefers-reduced-motion")


def check_controller_and_sample(controller: str, sample: str, view: str) -> None:
    assert_contains(controller, "invalid_keys = invalid_keys")
    assert_contains(controller, "valid = #missing_keys == 0 and #invalid_keys == 0")
    assert_contains(controller, "Configuration has invalid values")
    # Saving: check a private copy with the client parser, then replace the file.
    assert_contains(controller, "-m dhcp --check -c ")
    assert_contains(controller, 'fs.chmod(tmp, "0600")')
    assert_contains(controller, "fs.rename(tmp, CONF_PATH)")
    assert_not_contains(controller, ", 384)")

    assert_contains(sample, "# Try this on older JLU gateways")
    assert_not_contains(sample, "# profile='jlu-legacy'   #")
    assert_not_contains(sample, "# startup_delay_seconds=0  #")
    for line in sample.splitlines():
        if line.strip() and not line.startswith("#"):
            assert_contains(view, line.strip())


def main() -> int:
    repo_root = pathlib.Path(__file__).resolve().parents[2]
    files = repo_root / "drcom" / "files"
    luci = files / "usr" / "lib" / "lua" / "luci"
    controller = (luci / "controller" / "drcom.lua").read_text(encoding="utf-8")
    view = (luci / "view" / "drcom" / "form.htm").read_text(encoding="utf-8")
    sample = (files / "etc" / "drcom.conf").read_text(encoding="utf-8")
    init = (files / "etc" / "init.d" / "drcom").read_text(encoding="utf-8")
    parser = (repo_root / "drcom" / "src" / "config.rs").read_text(encoding="utf-8")
    client = (repo_root / "drcom" / "src" / "client.rs").read_text(encoding="utf-8")

    check(view.count("<script") == 1 and view.count(SCRIPT_OPEN) == 1, "page must have one inline script")
    script = view[view.index(SCRIPT_OPEN) + len(SCRIPT_OPEN):view.index("</script>")]
    css = view[view.index("<style"):view.index("</style>")]
    assert_not_contains(script, "<%")
    for external in ("src=", "@import", "url(", "http://", "https://"):
        assert_not_contains(view, external)
    # patch-package-layout.py renames this key for the release package.
    check(view.count("jludrcom.language") == 1, "language storage key must appear exactly once")

    page = Page()
    page.feed(re.sub(r"<%.*?%>", "", view, flags=re.S))
    page.close()
    text = parse_text_table(script)

    check_template(view, controller, page)
    check_markup(page, script)
    check_actions(page, script, controller, text)
    check_text(page, script, controller, init, client, text)
    check_parser_errors(script, controller, parser, text)
    check_json_fields(script, controller)
    check_polling(script)
    check_styles(css)
    check_controller_and_sample(controller, sample, view)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
