import assert from "node:assert/strict";
import { test } from "node:test";
import { chromium } from "playwright";
import {
  FIXTURE_PASSWORD,
  FIXTURE_SOURCE_PATH,
  FIXTURE_USERNAME,
  FIXTURE_WRONG_PASSWORD,
  OPERATOR_CSP,
  startOperatorFixture,
} from "./operator-fixture.mjs";

const DEFAULT_VIEWPORT = { width: 1280, height: 720 };
const WIDE_VIEWPORT = { width: 1366, height: 768 };
const STATION_UNREACHABLE_MESSAGE =
  "The station service did not respond. Check that CivicCast Lite is running, then try again.";

async function launchBrowser() {
  if (process.platform === "win32") {
    return chromium.launch({ channel: "msedge", headless: true });
  }
  return chromium.launch({ headless: true });
}

async function createTrackedPage(browser, fixture, viewport = DEFAULT_VIEWPORT) {
  const context = await browser.newContext({ viewport, locale: "en-US" });
  const externalRequests = [];
  const cspViolations = [];
  const pageErrors = [];

  await context.route("**/*", async (route) => {
    const requestUrl = route.request().url();
    let requestOrigin = "";
    try {
      requestOrigin = new URL(requestUrl).origin;
    } catch {
      requestOrigin = "";
    }
    if (requestOrigin === fixture.origin) {
      await route.continue();
      return;
    }
    externalRequests.push(requestUrl);
    await route.abort("blockedbyclient");
  });

  const page = await context.newPage();
  page.on("pageerror", (error) => pageErrors.push(String(error)));
  page.on("console", (message) => {
    if (message.type() === "error" && /content security policy/i.test(message.text())) {
      cspViolations.push(message.text());
    }
  });

  return {
    page,
    async assertClean() {
      assert.deepEqual(externalRequests, [], "operator console attempted unexpected external requests");
      assert.deepEqual(cspViolations, [], "operator console produced Content Security Policy violations");
      assert.deepEqual(pageErrors, [], "operator console produced uncaught page errors");
      assert.deepEqual(
        fixture.state.unhandledRequests,
        [],
        "operator console requested routes absent from the deterministic fixture",
      );
    },
    close: () => context.close(),
  };
}

function assertProductionCsp(response) {
  assert.ok(response, "operator document should return a navigation response");
  assert.equal(
    response.headers()["content-security-policy"],
    OPERATOR_CSP,
    "fixture must serve the production operator CSP unchanged",
  );
}

function assertProductionAssets(fixture) {
  for (const path of ["/operator.js", "/operator.css"]) {
    const asset = fixture.state.staticRequests.find((request) => request.path === path && request.status === 200);
    assert.ok(asset, `${path} should be served from the tracked production dist bundle`);
    assert.equal(asset.csp, OPERATOR_CSP, `${path} should preserve the production CSP`);
  }
}

async function openOperator(page, fixture) {
  const response = await page.goto(`${fixture.origin}/`, { waitUntil: "domcontentloaded" });
  assertProductionCsp(response);
}

async function signIn(page) {
  await page.getByRole("heading", { name: "Operator sign in.", exact: true }).waitFor({ state: "visible" });
  await page.getByLabel("Username", { exact: true }).fill(FIXTURE_USERNAME);
  await page.getByLabel("Password", { exact: true }).fill(FIXTURE_PASSWORD);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.getByText("Fixture Broadcast Station", { exact: true }).waitFor({ state: "visible" });
  await page.getByText("Console connected", { exact: true }).waitFor({ state: "visible" });
}

async function sidebarMetrics(page) {
  return page.evaluate(() => {
    const sidebar = document.querySelector("aside.sidebar");
    if (!(sidebar instanceof HTMLElement)) return null;
    const button = Array.from(sidebar.querySelectorAll("button")).find(
      (candidate) => candidate.textContent?.trim().endsWith("Settings"),
    );
    if (!(button instanceof HTMLElement)) return null;
    const rect = button.getBoundingClientRect();
    const style = getComputedStyle(sidebar);
    return {
      overflowY: style.overflowY,
      scrollHeight: sidebar.scrollHeight,
      clientHeight: sidebar.clientHeight,
      scrollTop: sidebar.scrollTop,
      buttonTop: rect.top,
      buttonBottom: rect.bottom,
      viewportHeight: window.innerHeight,
    };
  });
}

async function sidebarBrandMetrics(page) {
  return page.evaluate(() => {
    const sessionBar = document.querySelector(".auth-session-bar");
    const sidebar = document.querySelector("aside.sidebar");
    const brand = document.querySelector(".brand-lockup");
    if (
      !(sessionBar instanceof HTMLElement)
      || !(sidebar instanceof HTMLElement)
      || !(brand instanceof HTMLElement)
    ) return null;
    const barRect = sessionBar.getBoundingClientRect();
    const sidebarRect = sidebar.getBoundingClientRect();
    const brandRect = brand.getBoundingClientRect();
    return {
      scrollY: window.scrollY,
      barTop: barRect.top,
      barBottom: barRect.bottom,
      sidebarTop: sidebarRect.top,
      brandTop: brandRect.top,
    };
  });
}

function assertInitiallyClippedSidebar(metrics, viewport) {
  assert.ok(metrics, "desktop sidebar and its Settings route should exist");
  assert.ok(
    ["auto", "scroll"].includes(metrics.overflowY),
    `desktop sidebar should be scrollable at ${viewport.width}x${viewport.height}; found overflow-y: ${metrics.overflowY}`,
  );
  assert.ok(
    metrics.scrollHeight > metrics.clientHeight,
    `desktop sidebar should overflow at ${viewport.width}x${viewport.height}`,
  );
  assert.ok(
    metrics.buttonBottom > viewport.height,
    `last graphics route should begin below the ${viewport.height}px viewport before scrolling`,
  );
}

async function pointerReachesSettings(browser, fixture, viewport) {
  fixture.reset();
  const tracked = await createTrackedPage(browser, fixture, viewport);
  try {
    const { page } = tracked;
    await openOperator(page, fixture);
    await signIn(page);
    await page.getByRole("heading", { name: "Station overview", exact: true }).waitFor({ state: "visible" });

    const sidebar = page.locator("aside.sidebar");
    const settingsButton = sidebar.getByRole("button", { name: "Settings", exact: true });
    await sidebar.waitFor({ state: "visible" });
    await settingsButton.waitFor({ state: "attached" });

    const before = await sidebarMetrics(page);
    assertInitiallyClippedSidebar(before, viewport);

    const sidebarBox = await sidebar.boundingBox();
    assert.ok(sidebarBox, "sidebar should have a pointer target");
    await page.mouse.move(
      sidebarBox.x + sidebarBox.width / 2,
      sidebarBox.y + Math.min(sidebarBox.height / 2, 260),
    );
    const wheelDistance = Math.max(240, Math.ceil(before.buttonBottom - viewport.height + 48));
    await page.mouse.wheel(0, wheelDistance);
    await page.waitForFunction(
      (viewportHeight) => {
        const sidebarElement = document.querySelector("aside.sidebar");
        if (!(sidebarElement instanceof HTMLElement)) return false;
        const button = Array.from(sidebarElement.querySelectorAll("button")).find(
          (candidate) => candidate.textContent?.trim().endsWith("Settings"),
        );
        if (!(button instanceof HTMLElement)) return false;
        const rect = button.getBoundingClientRect();
        return sidebarElement.scrollTop > 0 && rect.top >= 0 && rect.bottom <= viewportHeight;
      },
      viewport.height,
      { timeout: 5_000 },
    );

    const after = await sidebarMetrics(page);
    assert.ok(after.scrollTop > 0, "pointer wheel should scroll the desktop sidebar");
    assert.ok(
      after.buttonTop >= 0 && after.buttonBottom <= viewport.height,
      "Settings route should be inside the viewport after pointer sidebar scrolling",
    );

    await settingsButton.click();
    await page.getByRole("heading", { name: "Settings & history", exact: true }).waitFor({ state: "visible" });
    await page.getByRole("heading", { name: "History", exact: true }).waitFor({ state: "visible" });
    assert.equal(new URL(page.url()).searchParams.get("view"), "cg-settings");
    assert.equal(await settingsButton.getAttribute("aria-current"), "page");
    await tracked.assertClean();
  } finally {
    await tracked.close();
  }
}

async function keyboardReachesSettings(browser, fixture, viewport) {
  fixture.reset();
  const tracked = await createTrackedPage(browser, fixture, viewport);
  try {
    const { page } = tracked;
    await openOperator(page, fixture);
    await signIn(page);
    await page.getByRole("heading", { name: "Station overview", exact: true }).waitFor({ state: "visible" });

    const sidebar = page.locator("aside.sidebar");
    const settingsButton = sidebar.getByRole("button", { name: "Settings", exact: true });
    await sidebar.waitFor({ state: "visible" });
    await settingsButton.waitFor({ state: "attached" });

    const before = await sidebarMetrics(page);
    assertInitiallyClippedSidebar(before, viewport);

    await page.waitForFunction(() => document.activeElement?.id === "station-workspace", undefined, {
      timeout: 5_000,
    });
    await page.keyboard.press("Shift+Tab");
    await page.waitForFunction(
      () => {
        const active = document.activeElement;
        return (
          active instanceof HTMLElement &&
          active.closest("aside.sidebar") !== null &&
          active.textContent?.trim().endsWith("Settings")
        );
      },
      undefined,
      { timeout: 5_000 },
    );
    await page.waitForFunction(
      (viewportHeight) => {
        const sidebarElement = document.querySelector("aside.sidebar");
        const active = document.activeElement;
        if (!(sidebarElement instanceof HTMLElement) || !(active instanceof HTMLElement)) return false;
        if (active.closest("aside.sidebar") === null || !active.textContent?.trim().endsWith("Settings")) return false;
        const rect = active.getBoundingClientRect();
        return sidebarElement.scrollTop > 0 && rect.top >= 0 && rect.bottom <= viewportHeight;
      },
      viewport.height,
      { timeout: 5_000 },
    );

    const after = await sidebarMetrics(page);
    assert.ok(after.scrollTop > 0, "keyboard focus should scroll the desktop sidebar to the last graphics route");
    assert.ok(
      after.buttonTop >= 0 && after.buttonBottom <= viewport.height,
      "keyboard focus should bring Settings inside the viewport",
    );

    await page.keyboard.press("Enter");
    await page.getByRole("heading", { name: "Settings & history", exact: true }).waitFor({ state: "visible" });
    await page.getByRole("heading", { name: "History", exact: true }).waitFor({ state: "visible" });
    assert.equal(new URL(page.url()).searchParams.get("view"), "cg-settings");
    assert.equal(await settingsButton.getAttribute("aria-current"), "page");
    await tracked.assertClean();
  } finally {
    await tracked.close();
  }
}

test("TEST-001 tracked operator bundle browser regression", { timeout: 120_000 }, async (t) => {
  const fixture = await startOperatorFixture();
  let browser;

  try {
    browser = await launchBrowser();
    t.diagnostic(
      `Browser: ${browser.version()}; ${process.platform === "win32" ? "Microsoft Edge channel" : "bundled Chromium"}`,
    );

    await t.test("invalid sign-in recovers, Media survives reload, and CSP holds", async () => {
      fixture.reset();
      const tracked = await createTrackedPage(browser, fixture);
      try {
        const { page } = tracked;
        await openOperator(page, fixture);
        await page.getByRole("heading", { name: "Operator sign in.", exact: true }).waitFor({ state: "visible" });

        await page.getByLabel("Username", { exact: true }).fill(FIXTURE_USERNAME);
        await page.getByLabel("Password", { exact: true }).fill(FIXTURE_WRONG_PASSWORD);
        await page.getByRole("button", { name: "Sign in", exact: true }).click();

        const alert = page.getByRole("alert").filter({ hasText: "Invalid fixture username or password." });
        await alert.waitFor({ state: "visible" });
        assert.equal((await alert.innerText()).trim(), "Invalid fixture username or password.");
        assert.equal(fixture.state.authenticated, false);
        assert.deepEqual(fixture.state.loginAttempts, [{ username: FIXTURE_USERNAME, ok: false }]);
        await page.getByRole("heading", { name: "Operator sign in.", exact: true }).waitFor({ state: "visible" });

        await page.getByLabel("Password", { exact: true }).fill(FIXTURE_PASSWORD);
        await page.getByRole("button", { name: "Sign in", exact: true }).click();
        await page.getByText("Fixture Broadcast Station", { exact: true }).waitFor({ state: "visible" });
        await page.getByText("Console connected", { exact: true }).waitFor({ state: "visible" });
        assert.equal(fixture.state.authenticated, true);
        assert.deepEqual(
          fixture.state.loginAttempts.map((attempt) => attempt.ok),
          [false, true],
        );

        const sidebar = page.locator("aside.sidebar");
        const mediaButton = sidebar.getByRole("button", { name: "Media", exact: true });
        await mediaButton.click();
        await page.getByRole("heading", { name: "Managed library", exact: true }).waitFor({ state: "visible" });
        assert.equal(new URL(page.url()).searchParams.get("view"), "media");
        assert.equal(await mediaButton.getAttribute("aria-current"), "page");

        await page.reload({ waitUntil: "domcontentloaded" });
        await page.getByRole("heading", { name: "Managed library", exact: true }).waitFor({ state: "visible" });
        assert.equal(new URL(page.url()).searchParams.get("view"), "media");
        assert.equal(await mediaButton.getAttribute("aria-current"), "page");
        assert.equal(fixture.state.loginAttempts.length, 2, "reload should reuse the authenticated fixture session");

        assertProductionAssets(fixture);
        await tracked.assertClean();
      } finally {
        await tracked.close();
      }
    });

    await t.test("failed ingest exposes an error and a manual retry succeeds", async () => {
      fixture.reset();
      const tracked = await createTrackedPage(browser, fixture);
      try {
        const { page } = tracked;
        await openOperator(page, fixture);
        await signIn(page);
        await page.locator("aside.sidebar").getByRole("button", { name: "Media", exact: true }).click();
        await page.getByRole("heading", { name: "Managed library", exact: true }).waitFor({ state: "visible" });

        const pathInput = page.getByLabel("Absolute source path", { exact: true });
        const importButton = page.getByRole("button", { name: "Import & verify", exact: true });
        await pathInput.fill(FIXTURE_SOURCE_PATH);

        fixture.state.ingestFailure = {
          status: 422,
          detail: "Fixture media path could not be admitted.",
        };
        await importButton.click();
        const failedStatus = page
          .getByRole("status")
          .filter({ hasText: "Fixture media path could not be admitted." });
        await failedStatus.waitFor({ state: "visible" });
        assert.match(await failedStatus.innerText(), /Fixture media path could not be admitted\./);
        assert.equal(await pathInput.inputValue(), FIXTURE_SOURCE_PATH);
        assert.equal(await importButton.isEnabled(), true);
        assert.equal(fixture.state.ingestRequests.length, 1);
        assert.equal(fixture.state.ingestRequests[0].status, 422);

        fixture.state.ingestFailure = null;
        await importButton.click();
        const admittedStatus = page.getByRole("status").filter({ hasText: "Media admitted." });
        await admittedStatus.waitFor({ state: "visible" });
        await page.waitForFunction(() => {
          const button = Array.from(document.querySelectorAll("button")).find(
            (candidate) => candidate.textContent?.trim() === "Import & verify",
          );
          return button instanceof HTMLButtonElement && !button.disabled;
        });

        assert.match(await admittedStatus.innerText(), /Media admitted\./);
        assert.equal(await pathInput.inputValue(), "");
        assert.deepEqual(
          fixture.state.ingestRequests.map((request) => request.status),
          [422, 200],
        );
        for (const request of fixture.state.ingestRequests) {
          assert.equal(request.body.source_path, FIXTURE_SOURCE_PATH);
          assert.match(request.body.job_id, /^[0-9a-f-]{36}$/);
        }
        assert.notEqual(
          fixture.state.ingestRequests[0].body.job_id,
          fixture.state.ingestRequests[1].body.job_id,
          "retry should submit a fresh idempotency identity",
        );
        await tracked.assertClean();
      } finally {
        await tracked.close();
      }
    });

    await t.test("live takeover advances through take and return", async () => {
      fixture.reset();
      const tracked = await createTrackedPage(browser, fixture);
      try {
        const { page } = tracked;
        await openOperator(page, fixture);
        await signIn(page);
        await page.locator("aside.sidebar").getByRole("button", { name: "Live", exact: true }).click();
        await page.getByRole("heading", { name: "Live operator console", exact: true }).waitFor({ state: "visible" });
        await page.locator(".live-source-card").filter({ hasText: "Fixture Chamber Feed" }).waitFor({ state: "visible" });
        await page.waitForFunction(() => {
          const button = Array.from(document.querySelectorAll("button")).find(
            (candidate) => candidate.textContent?.trim() === "Request arm",
          );
          return button instanceof HTMLButtonElement && !button.disabled;
        });

        await page.getByLabel("Reason", { exact: true }).fill("Fixture rehearsal takeover");
        await page.getByRole("button", { name: "Request arm", exact: true }).click();
        const takeLive = page.getByRole("button", { name: "Take Live", exact: true });
        await takeLive.waitFor({ state: "visible" });
        await page.getByRole("status").filter({ hasText: "Arm request submitted." }).waitFor({ state: "visible" });

        await takeLive.click();
        const takeDialog = page.getByRole("dialog", { name: "Take this source live?", exact: true });
        await takeDialog.waitFor({ state: "visible" });
        await takeDialog.getByRole("button", { name: "Confirm Take Live", exact: true }).click();

        const returnButton = page.getByRole("button", { name: "Return to Schedule", exact: true });
        await returnButton.waitFor({ state: "visible" });
        await page.locator(".live-state-banner").getByText("ON AIR", { exact: true }).waitFor({ state: "visible" });

        await returnButton.click();
        const returnDialog = page.getByRole("dialog", { name: "Return to Schedule?", exact: true });
        await returnDialog.waitFor({ state: "visible" });
        await returnDialog.getByRole("button", { name: "Confirm Return to Schedule", exact: true }).click();

        await page
          .getByText("Live session completed and schedule authority has been restored.", { exact: true })
          .waitFor({ state: "visible" });
        await page.getByRole("button", { name: "Start another session", exact: true }).waitFor({ state: "visible" });

        assert.deepEqual(fixture.state.liveTransitions, ["arm", "take", "return"]);
        assert.equal(fixture.state.liveSession.state, "completed");
        assert.notEqual(fixture.state.liveSession.taken_at_unix_ms, null);
        assert.notEqual(fixture.state.liveSession.returned_at_unix_ms, null);
        assert.equal(fixture.state.liveAuthorityRevision, 4);
        const auditStates = fixture.state.liveAudit.map((event) => event.state);
        for (const expected of ["arming", "armed", "take_requested", "on_air", "return_requested", "completed"]) {
          assert.ok(auditStates.includes(expected), `fixture audit should record ${expected}`);
        }
        await tracked.assertClean();
      } finally {
        await tracked.close();
      }
    });

    await t.test("UX-003 initial status outage shows a red retry state and recovers", async () => {
      fixture.reset();
      fixture.state.authStatusUnavailable = true;
      const tracked = await createTrackedPage(browser, fixture);
      try {
        const { page } = tracked;
        await openOperator(page, fixture);
        const alert = page.getByRole("alert").filter({ hasText: STATION_UNREACHABLE_MESSAGE });
        await alert.waitFor({ state: "visible" });
        assert.equal((await alert.innerText()).trim(), STATION_UNREACHABLE_MESSAGE);
        assert.equal(
          await page.getByRole("status").filter({ hasText: /Request failed with HTTP/ }).count(),
          0,
          "initial auth outage must not render a green transport-error notice",
        );
        const retry = page.getByRole("button", { name: "Retry connection", exact: true });
        await retry.waitFor({ state: "visible" });
        fixture.state.authStatusUnavailable = false;
        await retry.click();
        await page.getByRole("heading", { name: "Operator sign in.", exact: true }).waitFor({ state: "visible" });
        await tracked.assertClean();
      } finally {
        await tracked.close();
      }
    });

    await t.test("QA-003 sign-out failure stays authenticated and retry succeeds", async () => {
      fixture.reset();
      const tracked = await createTrackedPage(browser, fixture);
      try {
        const { page } = tracked;
        await openOperator(page, fixture);
        await signIn(page);
        fixture.state.logoutFailure = true;
        const signOut = page.getByRole("button", { name: "Sign out", exact: true });
        await signOut.click();
        const alert = page.getByRole("alert").filter({ hasText: "Sign-out service temporarily unavailable." });
        await alert.waitFor({ state: "visible" });
        assert.equal(fixture.state.authenticated, true, "failed sign-out must retain the session");
        assert.equal(await page.getByText("Fixture Broadcast Station", { exact: true }).isVisible(), true);
        assert.equal(await signOut.isEnabled(), true, "failed sign-out must re-enable retry");
        fixture.state.logoutFailure = false;
        await signOut.click();
        await page.getByRole("heading", { name: "Operator sign in.", exact: true }).waitFor({ state: "visible" });
        await page.getByRole("status").filter({ hasText: "Signed out." }).waitFor({ state: "visible" });
        assert.equal(fixture.state.authenticated, false);
        await tracked.assertClean();
      } finally {
        await tracked.close();
      }
    });

    await t.test("UX-004 sidebar brand starts below the session bar at page top", async () => {
      fixture.reset();
      const tracked = await createTrackedPage(browser, fixture, DEFAULT_VIEWPORT);
      try {
        const { page } = tracked;
        await openOperator(page, fixture);
        await signIn(page);
        await page.getByRole("heading", { name: "Station overview", exact: true }).waitFor({ state: "visible" });
        await page.evaluate(() => window.scrollTo(0, 0));
        const metrics = await sidebarBrandMetrics(page);
        assert.ok(metrics, "session bar, sidebar, and brand lockup should exist");
        assert.equal(metrics.scrollY, 0);
        assert.ok(metrics.barTop >= -0.5, "session bar should remain at the top of the viewport");
        assert.ok(
          metrics.sidebarTop >= metrics.barBottom - 0.5,
          `sidebar should start below the session bar (bar bottom ${metrics.barBottom}, sidebar top ${metrics.sidebarTop})`,
        );
        assert.ok(
          metrics.brandTop >= metrics.barBottom - 0.5,
          `brand lockup should clear the session bar (bar bottom ${metrics.barBottom}, brand top ${metrics.brandTop})`,
        );
        await tracked.assertClean();
      } finally {
        await tracked.close();
      }
    });

    await t.test("UX-001 pointer reaches Settings after sidebar scroll at 1280x720", async () => {
      await pointerReachesSettings(browser, fixture, DEFAULT_VIEWPORT);
    });

    await t.test("UX-001 pointer reaches Settings after sidebar scroll at 1366x768", async () => {
      await pointerReachesSettings(browser, fixture, WIDE_VIEWPORT);
    });

    await t.test("UX-001 keyboard reaches Settings after sidebar scroll at 1280x720", async () => {
      await keyboardReachesSettings(browser, fixture, DEFAULT_VIEWPORT);
    });

    await t.test("Agent Access UI saves policy, mints one-time token, revokes, and gates non-admins", async () => {
      fixture.reset();
      const tracked = await createTrackedPage(browser, fixture, DEFAULT_VIEWPORT);
      try {
        const { page } = tracked;
        await openOperator(page, fixture);
        await signIn(page);
        await page.getByRole("heading", { name: "Station overview", exact: true }).waitFor({ state: "visible" });

        await page.locator("aside.sidebar").getByRole("button", { name: "Agent Access", exact: true }).click();
        await page.getByRole("heading", { name: "Agent Access", exact: true }).waitFor({ state: "visible" });
        assert.equal(new URL(page.url()).searchParams.get("view"), "agent");

        // Audit metrics rendered from backend fixture
        await page.getByText("42", { exact: true }).waitFor({ state: "visible" });
        await page.getByText("mcp:tool:station_health", { exact: true }).waitFor({ state: "visible" });

        // Update policy & rate limit
        await page.getByLabel(/Allow delegated agents/).check();
        await page.getByLabel(/Rate limit/).fill("90");
        await page.getByRole("button", { name: "Save policy", exact: true }).click();
        await page.getByRole("status").filter({ hasText: "Agent access policy saved." }).waitFor({ state: "visible" });
        assert.equal(fixture.state.agentPolicy.delegated_agents_enabled, true);
        assert.equal(fixture.state.agentPolicy.rate_limit_per_minute, 90);

        // Mint bearer token and verify one-time reveal + dismiss
        await page.locator("#agent-token-name").fill("CI Reader");
        await page.getByRole("button", { name: "Create token", exact: true }).click();
        const bearerInput = page.locator("#minted-agent-bearer");
        await bearerInput.waitFor({ state: "visible" });
        assert.match(await bearerInput.inputValue(), /^ccl_agent_/);
        await page.getByRole("button", { name: "Dismiss", exact: true }).click();
        assert.equal(await bearerInput.count(), 0);

        // Two-click revoke
        await page.getByRole("button", { name: "Revoke", exact: true }).click();
        await page.getByRole("button", { name: "Confirm revoke", exact: true }).click();
        await page.getByRole("status").filter({ hasText: 'Revoked agent token "CI Reader".' }).waitFor({ state: "visible" });
        assert.ok(fixture.state.agentTokens[0].revoked_at_unix_ms !== null);

        await tracked.assertClean();
      } finally {
        await tracked.close();
      }

      // Non-admin read-only state
      fixture.reset();
      fixture.state.roles = ["meeting_operator"];
      const nonAdmin = await createTrackedPage(browser, fixture, DEFAULT_VIEWPORT);
      try {
        const { page } = nonAdmin;
        await openOperator(page, fixture);
        await signIn(page);
        await page.locator("aside.sidebar").getByRole("button", { name: "Agent Access", exact: true }).click();
        await page.getByRole("status").filter({ hasText: /Read-only access/ }).waitFor({ state: "visible" });
        assert.equal(await page.getByRole("button", { name: "Save policy", exact: true }).count(), 0);
        await nonAdmin.assertClean();
      } finally {
        await nonAdmin.close();
      }
    });
  } finally {
    if (browser) await browser.close();
    await fixture.close();
  }
});
