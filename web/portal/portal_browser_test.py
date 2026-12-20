"""Deterministic headless browser regressions for the static public portal.

Run from web/portal with Playwright installed for Python 3.13:

    py -3.13 portal_browser_test.py
"""

from __future__ import annotations

import json
import sys
import threading
import unittest
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse

from playwright.sync_api import Page, sync_playwright

PORTAL_DIR = Path(__file__).resolve().parent
CHANNELS = [
    {"id": "alpha", "name": "Alpha"},
    {"id": "beta", "name": "Beta"},
]
UNAVAILABLE_TEXT = (
    "Live channels aren't available right now. We'll keep checking every 15 seconds."
)
PORTAL_CSP = (
    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; "
    "connect-src 'self'; media-src 'self' blob:; object-src 'none'; "
    "base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
)
HLS_STUB = b"""
(() => {
  window.__hlsLoads = [];
  window.__hlsDestroyed = 0;
  window.Hls = class Hls {
    static isSupported() { return true; }
    static Events = { ERROR: "hlsError" };
    constructor() { this.handlers = {}; }
    on(event, handler) { this.handlers[event] = handler; }
    loadSource(url) { window.__hlsLoads.push(url); }
    attachMedia(video) { window.__hlsVideo = video; }
    destroy() { window.__hlsDestroyed += 1; }
  };
})();
"""
TRACKING_INIT_SCRIPT = """
(() => {
  window.__channelFetchCount = 0;
  window.__channelFetchFinished = 0;
  const originalFetch = window.fetch.bind(window);
  window.fetch = async (...args) => {
    const isChannels = String(args[0]).includes("channels.json");
    if (isChannels) window.__channelFetchCount += 1;
    const response = await originalFetch(...args);
    if (isChannels && !response.ok) {
      queueMicrotask(() => queueMicrotask(() => {
        window.__channelFetchFinished += 1;
      }));
    }
    return response;
  };
  const originalJson = Response.prototype.json;
  Response.prototype.json = async function(...args) {
    const value = await originalJson.apply(this, args);
    if (this.url.includes("channels.json")) {
      queueMicrotask(() => queueMicrotask(() => {
        window.__channelFetchFinished += 1;
      }));
    }
    return value;
  };
})();
"""


class PortalFixture:
    def __init__(self, channels=None, fail_channels=False):
        self._condition = threading.Condition()
        self.channels = list(CHANNELS if channels is None else channels)
        self.fail_channels = fail_channels
        self.channel_requests = 0
        self._held_request = None
        self._held_channels = None
        self._held_release = threading.Event()
        PortalHandler.fixture = self
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), PortalHandler)
        self._server.daemon_threads = True
        self._thread = threading.Thread(
            target=self._server.serve_forever,
            name="portal-fixture-server",
            daemon=True,
        )
        self._thread.start()

    @property
    def origin(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def configure(self, *, channels=None, fail_channels=None) -> None:
        with self._condition:
            if channels is not None:
                self.channels = list(channels)
            if fail_channels is not None:
                self.fail_channels = fail_channels

    def hold_channel_request(self, request_number: int, response_channels) -> None:
        with self._condition:
            self._held_request = request_number
            self._held_channels = list(response_channels)

    def wait_for_channel_requests(self, count: int, timeout: float = 5.0) -> None:
        with self._condition:
            if not self._condition.wait_for(
                lambda: self.channel_requests >= count, timeout=timeout
            ):
                raise AssertionError(
                    f"expected at least {count} channel requests; saw {self.channel_requests}"
                )

    def release_held_request(self) -> None:
        self._held_release.set()

    def handle_channels(self, handler: "PortalHandler") -> None:
        with self._condition:
            self.channel_requests += 1
            request_number = self.channel_requests
            self._condition.notify_all()
            hold = request_number == self._held_request
            held_channels = self._held_channels
            fail = self.fail_channels
            channels = list(self.channels)

        if hold:
            if not self._held_release.wait(timeout=10.0):
                handler.send_json(503, {"detail": "Fixture held response timed out."})
                return
            handler.send_json(200, held_channels)
            return
        if fail:
            handler.send_json(503, {"detail": "Fixture channel list unavailable."})
            return
        handler.send_json(200, channels)

    def close(self) -> None:
        self._held_release.set()
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=5.0)


class PortalHandler(BaseHTTPRequestHandler):
    fixture: PortalFixture

    def do_GET(self) -> None:
        path = urlparse(self.path).path
        if path in ("/portal", "/portal/"):
            return self.send_file("index.html", "text/html; charset=utf-8")
        if path == "/portal/player.js":
            return self.send_file("player.js", "text/javascript; charset=utf-8")
        if path == "/portal/hls.light.min.js":
            return self.send_bytes(200, HLS_STUB, "text/javascript; charset=utf-8")
        if path == "/portal/channels.json":
            return self.fixture.handle_channels(self)
        if path == "/favicon.ico":
            self.send_response(204)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_json(404, {"detail": "Fixture route not implemented."})

    def send_file(self, name: str, content_type: str) -> None:
        self.send_bytes(200, (PORTAL_DIR / name).read_bytes(), content_type)

    def send_json(self, status: int, value) -> None:
        self.send_bytes(
            status,
            json.dumps(value).encode("utf-8"),
            "application/json; charset=utf-8",
        )

    def send_bytes(self, status: int, body: bytes, content_type: str) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Security-Policy", PORTAL_CSP)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args) -> None:  # noqa: A002
        return


def wait_for_fetch_finished(page: Page, count: int) -> None:
    page.wait_for_function(
        "expected => window.__channelFetchFinished >= expected",
        arg=count,
        timeout=5000,
    )
    page.evaluate("() => Promise.resolve().then(() => Promise.resolve()).then(() => true)")


def hls_loads(page: Page):
    return page.evaluate("() => window.__hlsLoads || []")


class PortalBrowserRegression(unittest.TestCase):
    @contextmanager
    def browser_page(self, fixture: PortalFixture, *, install_clock: bool = False):
        with sync_playwright() as playwright:
            launch_options = {"headless": True}
            if sys.platform == "win32":
                launch_options["channel"] = "msedge"
            browser = playwright.chromium.launch(**launch_options)
            context = browser.new_context(
                viewport={"width": 1280, "height": 720},
                locale="en-US",
            )
            external_requests: list[str] = []
            page_errors: list[str] = []
            csp_violations: list[str] = []

            def record_request(request) -> None:
                url = request.url
                if not (url.startswith(fixture.origin) or url.startswith(("data:", "blob:"))):
                    external_requests.append(url)

            def record_console(message) -> None:
                if message.type == "error" and "content security policy" in message.text.lower():
                    csp_violations.append(message.text)

            context.add_init_script(TRACKING_INIT_SCRIPT)
            page = context.new_page()
            page.on("request", record_request)
            page.on("pageerror", lambda error: page_errors.append(str(error)))
            page.on("console", record_console)
            if install_clock:
                page.clock.install()
            try:
                yield page, external_requests, page_errors, csp_violations
            finally:
                context.close()
                browser.close()

    def assert_clean(self, external_requests, page_errors, csp_violations) -> None:
        self.assertEqual(external_requests, [], "portal attempted an external request")
        self.assertEqual(page_errors, [], "portal produced an uncaught page error")
        self.assertEqual(csp_violations, [], "portal produced a Content Security Policy violation")

    def test_unavailable_empty_manual_retry_and_automatic_poll(self) -> None:
        fixture = PortalFixture(fail_channels=True)
        try:
            with self.browser_page(fixture, install_clock=True) as (
                page,
                external_requests,
                page_errors,
                csp_violations,
            ):
                page.goto(f"{fixture.origin}/portal/", wait_until="domcontentloaded")
                wait_for_fetch_finished(page, 1)

                alert = page.get_by_role("alert")
                alert.wait_for(state="visible", timeout=5000)
                self.assertIn(UNAVAILABLE_TEXT, alert.inner_text())
                retry = page.get_by_role("button", name="Try again", exact=True)
                self.assertTrue(retry.is_visible())
                self.assertTrue(page.locator("video").is_hidden())
                self.assertTrue(page.locator("#channel").is_disabled())
                self.assertEqual(page.evaluate("window.__channelFetchCount"), 1)

                fixture.configure(channels=[], fail_channels=False)
                retry.click()
                wait_for_fetch_finished(page, 2)

                page.get_by_role("status").filter(
                    has_text="No channels are on air right now."
                ).wait_for(state="visible")
                self.assertTrue(alert.is_hidden())
                self.assertTrue(page.locator("video").is_hidden())
                self.assertTrue(page.locator("#channel").is_disabled())
                self.assertEqual(page.evaluate("window.__channelFetchCount"), 2)

                fixture.configure(channels=CHANNELS, fail_channels=False)
                page.clock.run_for(15_000)
                wait_for_fetch_finished(page, 3)

                page.get_by_role("status").filter(
                    has_text="Connecting to Alpha\u2026"
                ).wait_for(state="visible")
                self.assertEqual(page.locator("#channel").input_value(), "alpha")
                self.assertEqual(
                    page.locator("#channel option").all_text_contents(),
                    ["Alpha", "Beta"],
                )
                self.assertTrue(page.locator("#channel").is_enabled())
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(hls_loads(page), ["./alpha/live.m3u8"])
                self.assertEqual(page.evaluate("window.__channelFetchCount"), 3)

                page.clock.run_for(15_000)
                wait_for_fetch_finished(page, 4)
                self.assertEqual(page.evaluate("window.__channelFetchCount"), 4)
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(hls_loads(page), ["./alpha/live.m3u8"])
                self.assertEqual(page.locator("#channel").input_value(), "alpha")

                page.clock.run_for(5_000)
                self.assertEqual(page.evaluate("window.__channelFetchCount"), 4)

                self.assert_clean(external_requests, page_errors, csp_violations)
        finally:
            fixture.close()

    def test_bad_deep_link_back_forward_reload_and_default_route(self) -> None:
        fixture = PortalFixture()
        try:
            with self.browser_page(fixture, install_clock=True) as (
                page,
                external_requests,
                page_errors,
                csp_violations,
            ):
                page.goto(
                    f"{fixture.origin}/portal/?channel=ghost",
                    wait_until="domcontentloaded",
                )
                wait_for_fetch_finished(page, 1)

                bad_status = page.get_by_role("status").filter(
                    has_text="This channel is unavailable. Choose another channel."
                )
                bad_status.wait_for(state="visible")
                self.assertTrue(page.get_by_role("alert").is_hidden())
                self.assertTrue(page.locator("video").is_hidden())
                self.assertTrue(page.locator("#channel").is_enabled())
                self.assertEqual(
                    page.locator("#channel option").all_text_contents(),
                    ["Alpha", "Beta"],
                )
                self.assertEqual(
                    page.evaluate("document.querySelector('#channel').selectedIndex"),
                    -1,
                )
                self.assertEqual(hls_loads(page), [])

                page.locator("#channel").select_option("alpha")
                page.wait_for_url(f"{fixture.origin}/portal/?channel=alpha")
                page.wait_for_function("window.__hlsLoads.length === 1")
                page.wait_for_function(
                    "document.querySelector('#channel').value === 'alpha'"
                )
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(hls_loads(page), ["./alpha/live.m3u8"])

                page.go_back()
                page.wait_for_url(f"{fixture.origin}/portal/?channel=ghost")
                wait_for_fetch_finished(page, 2)
                bad_status.wait_for(state="visible")
                self.assertTrue(page.locator("video").is_hidden())
                self.assertEqual(
                    page.evaluate("document.querySelector('#channel').selectedIndex"),
                    -1,
                )
                self.assertEqual(hls_loads(page), ["./alpha/live.m3u8"])

                page.go_forward()
                page.wait_for_url(f"{fixture.origin}/portal/?channel=alpha")
                wait_for_fetch_finished(page, 3)
                page.wait_for_function("window.__hlsLoads.length === 2")
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(
                    hls_loads(page),
                    ["./alpha/live.m3u8", "./alpha/live.m3u8"],
                )

                page.reload(wait_until="domcontentloaded")
                wait_for_fetch_finished(page, 1)
                page.wait_for_function("window.__hlsLoads.length === 1")
                self.assertEqual(page.locator("#channel").input_value(), "alpha")
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(hls_loads(page), ["./alpha/live.m3u8"])

                page.locator("#channel").select_option("beta")
                page.wait_for_url(f"{fixture.origin}/portal/?channel=beta")
                page.wait_for_function("window.__hlsLoads.length === 2")
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(hls_loads(page), ["./alpha/live.m3u8", "./beta/live.m3u8"])

                page.go_back()
                page.wait_for_url(f"{fixture.origin}/portal/?channel=alpha")
                wait_for_fetch_finished(page, 2)
                page.wait_for_function("window.__hlsLoads.length === 3")
                self.assertEqual(page.locator("#channel").input_value(), "alpha")
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(
                    hls_loads(page)[-1],
                    "./alpha/live.m3u8",
                )

                page.go_forward()
                page.wait_for_url(f"{fixture.origin}/portal/?channel=beta")
                wait_for_fetch_finished(page, 3)
                page.wait_for_function("window.__hlsLoads.length === 4")
                self.assertEqual(page.locator("#channel").input_value(), "beta")
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(hls_loads(page)[-1], "./beta/live.m3u8")

                page.goto(f"{fixture.origin}/portal/", wait_until="domcontentloaded")
                wait_for_fetch_finished(page, 1)
                page.wait_for_function("window.__hlsLoads.length === 1")
                self.assertEqual(page.locator("#channel").input_value(), "alpha")
                self.assertTrue(page.locator("video").is_visible())

                page.locator("#channel").select_option("beta")
                page.wait_for_url(f"{fixture.origin}/portal/?channel=beta")
                page.wait_for_function("window.__hlsLoads.length === 2")

                fixture.configure(fail_channels=True)
                page.go_back()
                page.wait_for_url(f"{fixture.origin}/portal/")
                wait_for_fetch_finished(page, 2)
                page.get_by_role("alert").wait_for(state="visible")
                page.wait_for_function("window.__hlsLoads.length === 3")
                self.assertEqual(page.locator("#channel").input_value(), "alpha")
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(hls_loads(page)[-1], "./alpha/live.m3u8")

                fixture.configure(fail_channels=False)
                page.reload(wait_until="domcontentloaded")
                wait_for_fetch_finished(page, 1)
                page.wait_for_function("window.__hlsLoads.length === 1")
                self.assertEqual(page.locator("#channel").input_value(), "alpha")
                self.assertTrue(page.locator("video").is_visible())

                self.assert_clean(external_requests, page_errors, csp_violations)
        finally:
            fixture.close()

    def test_overlapping_responses_cannot_replace_a_newer_route(self) -> None:
        fixture = PortalFixture()
        fixture.hold_channel_request(
            2,
            [{"id": "stale", "name": "Stale"}],
        )
        try:
            with self.browser_page(fixture, install_clock=True) as (
                page,
                external_requests,
                page_errors,
                csp_violations,
            ):
                page.goto(f"{fixture.origin}/portal/", wait_until="domcontentloaded")
                wait_for_fetch_finished(page, 1)
                self.assertEqual(page.locator("#channel").input_value(), "alpha")

                page.locator("#channel").select_option("beta")
                page.wait_for_url(f"{fixture.origin}/portal/?channel=beta")
                page.wait_for_function("window.__hlsLoads.length === 2")
                self.assertEqual(
                    hls_loads(page),
                    ["./alpha/live.m3u8", "./beta/live.m3u8"],
                )

                page.evaluate("history.back()")
                page.wait_for_url(f"{fixture.origin}/portal/")
                fixture.wait_for_channel_requests(2)

                page.evaluate("history.forward()")
                page.wait_for_url(f"{fixture.origin}/portal/?channel=beta")
                fixture.wait_for_channel_requests(3)
                wait_for_fetch_finished(page, 2)
                self.assertEqual(page.locator("#channel").input_value(), "beta")
                self.assertEqual(
                    page.locator("#channel option").all_text_contents(),
                    ["Alpha", "Beta"],
                )
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(
                    hls_loads(page),
                    [
                        "./alpha/live.m3u8",
                        "./beta/live.m3u8",
                        "./alpha/live.m3u8",
                        "./beta/live.m3u8",
                    ],
                )

                fixture.release_held_request()
                wait_for_fetch_finished(page, 3)
                page.evaluate(
                    "() => Promise.resolve().then(() => Promise.resolve()).then(() => true)"
                )

                self.assertEqual(
                    page.url,
                    f"{fixture.origin}/portal/?channel=beta",
                )
                self.assertEqual(page.locator("#channel").input_value(), "beta")
                self.assertEqual(
                    page.locator("#channel option").all_text_contents(),
                    ["Alpha", "Beta"],
                )
                self.assertTrue(page.locator("video").is_visible())
                self.assertEqual(
                    hls_loads(page),
                    [
                        "./alpha/live.m3u8",
                        "./beta/live.m3u8",
                        "./alpha/live.m3u8",
                        "./beta/live.m3u8",
                    ],
                )

                self.assert_clean(external_requests, page_errors, csp_violations)
        finally:
            fixture.close()


if __name__ == "__main__":
    unittest.main(verbosity=2)