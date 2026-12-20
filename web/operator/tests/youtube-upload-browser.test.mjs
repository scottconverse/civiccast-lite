import assert from "node:assert/strict";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { chromium } from "playwright";
import { createServer } from "vite";

const here = dirname(fileURLToPath(import.meta.url));
const operatorRoot = resolve(here, "..");

const CHANNEL_A = { channel_id: `UC${"A".repeat(22)}`, channel_title: "Channel A" };
const CHANNEL_B = { channel_id: `UC${"B".repeat(22)}`, channel_title: "Channel B" };
const CHANNEL_C = { channel_id: `UC${"C".repeat(22)}`, channel_title: "Channel C" };

function makeJob(jobId, channel, state = "ready", extra = {}) {
  const job = {
    job_id: jobId,
    state,
    uploaded_bytes: state === "ready" || state === "processing" ? 100 : 0,
    total_bytes: 100,
    visibility: "private",
    watch_url: state === "ready" ? "https://www.youtube.com/watch?v=aaaaaaaaaaa" : null,
    failure: null,
  };
  if (channel) {
    job.channel_id = channel.channel_id;
    job.channel_title = channel.channel_title;
  }
  return { ...job, ...extra };
}

function hasKnownWatchUrl(job) {
  if (typeof job.watch_url !== "string") return false;
  try {
    const url = new URL(job.watch_url);
    return url.protocol === "https:"
      && (url.hostname === "youtube.com" || url.hostname === "www.youtube.com")
      && url.pathname === "/watch"
      && /^[A-Za-z0-9_-]{11}$/.test(url.searchParams.get("v") ?? "");
  } catch {
    return false;
  }
}

function createFixture({ connection = CHANNEL_B, jobs = [], ignoreFilters = false } = {}) {
  const state = {
    connection: connection ? { ...connection } : null,
    jobs: jobs.map((job) => ({ ...job, asset_id: job.asset_id ?? "asset-1" })),
    ignoreFilters,
    postRequests: [],
    jobListRequests: [],
    connectionRequests: 0,
    postHandler: null,
    recheckRequests: [],
    recheckHandler: null,
    unhandled: [],
    nextJob: 1,
  };

  function publicJob(job) {
    const { asset_id: _assetId, ...view } = job;
    return view;
  }

  function latestJob(url) {
    const assetId = url.searchParams.get("asset_id") ?? "asset-1";
    const channelId = url.searchParams.get("channel_id");
    const excludeChannelId = url.searchParams.get("exclude_channel_id");
    const matching = state.jobs.filter((job) => job.asset_id === assetId);
    if (!state.ignoreFilters) {
      if (channelId) {
        const exact = matching.filter((job) => job.channel_id === channelId);
        return exact.length ? publicJob(exact[exact.length - 1]) : null;
      }
      if (excludeChannelId) {
        const other = matching.filter((job) => job.channel_id !== excludeChannelId);
        return other.length ? publicJob(other[other.length - 1]) : null;
      }
    }
    return matching.length ? publicJob(matching[matching.length - 1]) : null;
  }

  function sendJson(route, status, body) {
    return route.fulfill({
      status,
      contentType: "application/json; charset=utf-8",
      body: JSON.stringify(body),
    });
  }

  async function handle(route) {
    const request = route.request();
    const method = request.method();
    const url = new URL(request.url());
    const path = url.pathname;

    if (path === "/api/v1/youtube-uploads/connection" && method === "GET") {
      state.connectionRequests += 1;
      return sendJson(route, 200, state.connection);
    }

    if (path === "/api/v1/youtube-uploads/jobs" && method === "GET") {
      state.jobListRequests.push({
        channelId: url.searchParams.get("channel_id"),
        excludeChannelId: url.searchParams.get("exclude_channel_id"),
      });
      return sendJson(route, 200, latestJob(url));
    }

    if (path === "/api/v1/youtube-uploads/jobs" && method === "POST") {
      const body = request.postDataJSON();
      state.postRequests.push(body);
      if (state.postHandler) {
        const handled = await state.postHandler(body, state);
        if (handled.abort) return route.abort("failed");
        return sendJson(
          route,
          handled.status ?? 500,
          handled.body ?? { error: { code: handled.code ?? "internal_error", message: "Fixture failure." } },
        );
      }
      if (!state.connection) {
        return sendJson(route, 409, { error: { code: "youtube_not_connected", message: "Not connected." } });
      }
      if (state.connection.channel_id !== body.expected_channel_id) {
        return sendJson(route, 409, { error: { code: "connection_changed", message: "Connection changed." } });
      }
      const created = makeJob(`job-${state.nextJob++}`, state.connection, "pending");
      state.jobs.push({ ...created, asset_id: body.asset_id });
      return sendJson(route, 202, created);
    }

    const recheckMatch = path.match(/^\/api\/v1\/youtube-uploads\/jobs\/([^/]+)\/recheck$/);
    if (recheckMatch && method === "POST") {
      const jobId = decodeURIComponent(recheckMatch[1]);
      state.recheckRequests.push({
        jobId,
        csrf: request.headers()["x-townlight-csrf"] ?? null,
      });
      if (state.recheckHandler) {
        const handled = await state.recheckHandler(jobId, state);
        if (handled?.abort) return route.abort("failed");
        if (handled) {
          return sendJson(
            route,
            handled.status ?? 500,
            handled.body ?? { error: { code: handled.code ?? "internal_error", message: "Fixture failure." } },
          );
        }
      }
      if (!state.connection) {
        return sendJson(route, 409, { error: { code: "youtube_not_connected", message: "Not connected." } });
      }
      const found = state.jobs.find((job) => job.job_id === jobId);
      if (!found) {
        return sendJson(route, 404, { error: { code: "not_found", message: "Not found." } });
      }
      if (found.channel_id !== state.connection.channel_id) {
        return sendJson(route, 409, { error: { code: "connection_changed", message: "Connection changed." } });
      }
      if (found.state === "processing" || found.state === "ready") {
        return sendJson(route, 200, publicJob(found));
      }
      if (found.state !== "needs_review" || !hasKnownWatchUrl(found)) {
        return sendJson(route, 409, { error: { code: "processing_recheck_unavailable", message: "Recheck unavailable." } });
      }
      found.state = "processing";
      found.failure = null;
      return sendJson(route, 200, publicJob(found));
    }

    const jobMatch = path.match(/^\/api\/v1\/youtube-uploads\/jobs\/([^/]+)$/);
    if (jobMatch && method === "GET") {
      const found = state.jobs.find((job) => job.job_id === decodeURIComponent(jobMatch[1]));
      if (!found) {
        return sendJson(route, 404, { error: { code: "not_found", message: "Not found." } });
      }
      return sendJson(route, 200, publicJob(found));
    }

    state.unhandled.push({ method, path: `${path}${url.search}` });
    return sendJson(route, 500, { error: { code: "unhandled_fixture", message: "Unexpected fixture request." } });
  }

  return {
    state,
    handle,
    addJob(job) {
      state.jobs.push({ ...job, asset_id: job.asset_id ?? "asset-1" });
    },
  };
}

async function startHarnessServer() {
  const server = await createServer({
    root: operatorRoot,
    configFile: false,
    appType: "custom",
    logLevel: "silent",
    plugins: [
      react(),
      {
        name: "youtube-upload-harness",
        configureServer(vite) {
          vite.middlewares.use(async (request, response, next) => {
            if (request.url === "/youtube-upload-test" || request.url === "/youtube-upload-test/") {
              try {
                const html = '<!doctype html><html><head><meta charset="utf-8"><title>YouTube upload fixture</title></head><body><div id="root"></div><script type="module" src="/tests/youtube-upload-test-harness.tsx"></script></body></html>';
                const transformed = await vite.transformIndexHtml(request.url, html);
                response.statusCode = 200;
                response.setHeader("Content-Type", "text/html; charset=utf-8");
                response.end(transformed);
              } catch (error) {
                next(error);
              }
              return;
            }
            next();
          });
        },
      },
    ],
    server: { host: "127.0.0.1", port: 0, strictPort: false },
  });
  await server.listen();
  const address = server.httpServer?.address();
  if (!address || typeof address === "string") {
    throw new Error("YouTube upload fixture server did not bind to a TCP port.");
  }
  return { server, origin: `http://127.0.0.1:${address.port}` };
}

async function launchBrowser() {
  if (process.platform === "win32") {
    return chromium.launch({ channel: "msedge", headless: true });
  }
  return chromium.launch({ headless: true });
}

async function withPage(browser, origin, fixture, run) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, locale: "en-US" });
  await context.addCookies([{ name: "townlight_csrf_v1", value: "fixture-csrf", url: origin }]);
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(String(error)));
  await page.route("**/api/v1/youtube-uploads/**", (route) => fixture.handle(route));
  try {
    await page.goto(`${origin}/youtube-upload-test`, { waitUntil: "domcontentloaded" });
    await page.locator('section[aria-label="YouTube upload"]').waitFor({ state: "visible" });
    await run(page);
    assert.deepEqual(fixture.state.unhandled, [], "YouTube upload fixture received an unexpected request");
    assert.deepEqual(pageErrors, [], "YouTube upload test produced an uncaught page error");
  } finally {
    await context.close();
  }
}

async function uploadText(page) {
  return (await page.locator('section[aria-label="YouTube upload"]').innerText()).replace(/\s+/g, " ");
}

async function selectAudience(page) {
  await page.getByLabel("Audience (required)", { exact: true }).selectOption("no");
}

test("YouTube upload destination separation, warnings, and definite rejection", { timeout: 120_000 }, async (t) => {
  const { server, origin } = await startHarnessServer();
  const browser = await launchBrowser();
  try {
    t.diagnostic(`Browser: ${browser.version()}; ${process.platform === "win32" ? "Microsoft Edge channel" : "bundled Chromium"}`);

    await t.test("prior-channel job is shown with its original channel and does not lock a new destination", async () => {
      const fixture = createFixture({
        connection: CHANNEL_B,
        jobs: [makeJob("job-a", CHANNEL_A, "ready")],
      });
      await withPage(browser, origin, fixture, async (page) => {
        await page.getByRole("heading", { name: "Previous upload", exact: true }).waitFor({ state: "visible" });
        assert.equal(await page.getByRole("heading", { name: "Current destination upload", exact: true }).count(), 0);
        const before = await uploadText(page);
        assert.match(before, /Original destination: Channel A/);
        assert.match(before, new RegExp(`Original channel ID: ${CHANNEL_A.channel_id}`));
        assert.match(before, /Previous upload warning: This recording was already sent to Channel A\. Starting a new upload will send a separate copy to Channel B\./);
        assert.equal(fixture.state.postRequests.length, 0, "opening the panel must not submit automatically");

        const start = page.getByRole("button", { name: "Start upload", exact: true });
        assert.equal(await start.isDisabled(), true, "audience confirmation is required before submission");
        await selectAudience(page);
        assert.equal(await start.isEnabled(), true, "a prior-channel job must not lock the new destination");

        await start.click();
        await page.getByRole("heading", { name: "Current destination upload", exact: true }).waitFor({ state: "visible" });
        assert.equal(fixture.state.postRequests.length, 1);
        assert.equal(fixture.state.postRequests[0].expected_channel_id, CHANNEL_B.channel_id);
        const after = await uploadText(page);
        assert.match(after, /Original destination: Channel A/);
        assert.match(after, /Destination: Channel B/);
        assert.match(after, /Current destination upload/);
        assert.equal(await start.isDisabled(), true, "the current destination job locks another submission");
      });
    });

    await t.test("current and previous destination jobs remain separate when both exist", async () => {
      const fixture = createFixture({
        connection: CHANNEL_B,
        jobs: [
          makeJob("job-a", CHANNEL_A, "ready"),
          makeJob("job-b", CHANNEL_B, "processing"),
        ],
      });
      await withPage(browser, origin, fixture, async (page) => {
        await page.getByRole("heading", { name: "Previous upload", exact: true }).waitFor({ state: "visible" });
        await page.getByRole("heading", { name: "Current destination upload", exact: true }).waitFor({ state: "visible" });
        const text = await uploadText(page);
        assert.match(text, /Original destination: Channel A/);
        assert.match(text, /Destination: Channel B/);
        assert.match(text, /Posting is locked because an upload to this destination already exists \(processing on youtube\)\./);
        assert.equal(fixture.state.postRequests.length, 0);
      });
    });

    await t.test("current needs-review job offers recheck and previous job does not", async () => {
      const fixture = createFixture({
        connection: CHANNEL_B,
        jobs: [
          makeJob("job-a", CHANNEL_A, "needs_review", {
            uploaded_bytes: 100,
            watch_url: "https://www.youtube.com/watch?v=aaaaaaaaaaa",
            failure: "youtube_upload_processing_deadline",
          }),
          makeJob("job-b", CHANNEL_B, "needs_review", {
            uploaded_bytes: 100,
            watch_url: "https://www.youtube.com/watch?v=bbbbbbbbbbb",
            failure: "youtube_upload_processing_deadline",
          }),
        ],
      });
      await withPage(browser, origin, fixture, async (page) => {
        const previousCard = page.getByRole("status", { name: "Previous upload", exact: true });
        const currentCard = page.getByRole("status", { name: "Current destination upload", exact: true });
        await previousCard.waitFor({ state: "visible" });
        await currentCard.waitFor({ state: "visible" });
        assert.equal(
          await previousCard.getByRole("button", { name: "Check processing again", exact: true }).count(),
          0,
        );
        await currentCard.getByRole("button", { name: "Check processing again", exact: true }).click();
        await currentCard.getByText("Status: Processing on YouTube", { exact: true }).waitFor({ state: "visible" });
        assert.equal(
          await currentCard.getByRole("button", { name: "Check processing again", exact: true }).count(),
          0,
        );
        assert.equal(fixture.state.recheckRequests.length, 1);
        assert.equal(fixture.state.recheckRequests[0].jobId, "job-b");
        assert.equal(fixture.state.recheckRequests[0].csrf, "fixture-csrf");
        assert.equal(fixture.state.jobs.find((job) => job.job_id === "job-a").state, "needs_review");
        assert.equal(fixture.state.jobs.find((job) => job.job_id === "job-b").state, "processing");
      });
    });

    await t.test("stale recheck responses are isolated and failed checks can be retried", async () => {
      const fixture = createFixture({
        connection: CHANNEL_B,
        jobs: [makeJob("job-b", CHANNEL_B, "needs_review", {
          uploaded_bytes: 100,
          watch_url: "https://www.youtube.com/watch?v=bbbbbbbbbbb",
          failure: "youtube_upload_processing_deadline",
        })],
      });
      fixture.state.recheckHandler = (jobId) => {
        fixture.state.recheckHandler = null;
        return {
          status: 200,
          body: {
            job_id: jobId,
            state: "ready",
            uploaded_bytes: 100,
            total_bytes: 100,
            visibility: "private",
            watch_url: "https://www.youtube.com/watch?v=ccccccccccc",
            failure: null,
            channel_id: CHANNEL_C.channel_id,
            channel_title: CHANNEL_C.channel_title,
          },
        };
      };
      await withPage(browser, origin, fixture, async (page) => {
        const currentCard = page.getByRole("status", { name: "Current destination upload", exact: true });
        await currentCard.waitFor({ state: "visible" });
        const recheck = currentCard.getByRole("button", { name: "Check processing again", exact: true });
        await recheck.click();
        await currentCard.getByRole("alert").waitFor({ state: "visible" });
        assert.match(await currentCard.innerText(), /The upload status response did not match this destination\. Try again\./);
        assert.match(await currentCard.innerText(), /Status: Needs review/);
        assert.equal(await recheck.isEnabled(), true);
        await recheck.click();
        await currentCard.getByText("Status: Processing on YouTube", { exact: true }).waitFor({ state: "visible" });
        assert.equal(fixture.state.recheckRequests.length, 2);
      });
    });

    await t.test("needs-review job without a known video has no recheck action", async () => {
      const fixture = createFixture({
        connection: CHANNEL_B,
        jobs: [makeJob("job-b", CHANNEL_B, "needs_review", {
          watch_url: null,
          failure: "youtube_upload_processing_retry_limit",
        })],
      });
      await withPage(browser, origin, fixture, async (page) => {
        const currentCard = page.getByRole("status", { name: "Current destination upload", exact: true });
        await currentCard.waitFor({ state: "visible" });
        assert.match(await currentCard.innerText(), /Status: Needs review/);
        assert.equal(
          await currentCard.getByRole("button", { name: "Check processing again", exact: true }).count(),
          0,
        );
      });
    });

    await t.test("legacy job without channel attribution is not relabeled as the current destination", async () => {
      const legacy = makeJob("legacy-job", null, "ready");
      delete legacy.channel_id;
      delete legacy.channel_title;
      const fixture = createFixture({
        connection: CHANNEL_B,
        jobs: [legacy],
        ignoreFilters: true,
      });
      await withPage(browser, origin, fixture, async (page) => {
        await page.getByRole("heading", { name: "Previous upload", exact: true }).waitFor({ state: "visible" });
        assert.equal(await page.getByRole("heading", { name: "Current destination upload", exact: true }).count(), 0);
        const text = await uploadText(page);
        assert.match(text, /Original destination: Channel not recorded/);
        assert.match(text, /Original channel ID: Not recorded/);
        await selectAudience(page);
        assert.equal(
          await page.getByRole("button", { name: "Start upload", exact: true }).isEnabled(),
          true,
          "an unattributed legacy job must not be presented as the current destination job",
        );
      });
    });

    await t.test("connection_changed 409 reloads destination, clears stale confirmation, and never auto-retries", async () => {
      const fixture = createFixture({
        connection: CHANNEL_B,
        jobs: [makeJob("job-a", CHANNEL_A, "ready")],
      });
      fixture.state.postHandler = () => {
        fixture.state.connection = CHANNEL_C;
        fixture.state.postHandler = null;
        return { status: 409, body: { error: { code: "connection_changed", message: "Connection changed." } } };
      };
      await withPage(browser, origin, fixture, async (page) => {
        await page.getByRole("heading", { name: "Upload to YouTube", exact: true }).waitFor({ state: "visible" });
        await page.getByLabel("Privacy", { exact: true }).selectOption("public");
        const publicConfirm = page.getByLabel("I confirm this video will be publicly visible.", { exact: true });
        await publicConfirm.check();
        await selectAudience(page);
        const start = page.getByRole("button", { name: "Start upload", exact: true });
        assert.equal(await start.isEnabled(), true);
        await start.click();

        await page.waitForFunction(() => {
          const section = document.querySelector('section[aria-label="YouTube upload"]');
          return section instanceof HTMLElement && section.innerText.includes("Verified destination: Channel C");
        });
        assert.equal(fixture.state.postRequests.length, 1, "a definite 409 must not trigger an automatic retry");
        const text = await uploadText(page);
        assert.match(text, /The YouTube connection changed before this upload started\. Review the verified destination and confirm again\./);
        assert.match(text, /Verified destination: Channel C/);
        assert.equal(await publicConfirm.isChecked(), false, "fresh public confirmation is required after reload");
        assert.equal(await start.isDisabled(), true, "the reloaded form must require fresh confirmation");
        await publicConfirm.check();
        assert.equal(await start.isEnabled(), true);
        await start.click();
        await page.getByRole("heading", { name: "Current destination upload", exact: true }).waitFor({ state: "visible" });
        assert.equal(fixture.state.postRequests.length, 2);
        assert.equal(fixture.state.postRequests[1].expected_channel_id, CHANNEL_C.channel_id);
      });
    });

    await t.test("youtube_not_connected 409 reloads to the disconnected state without a retry", async () => {
      const fixture = createFixture({ connection: CHANNEL_B, jobs: [] });
      fixture.state.postHandler = () => {
        fixture.state.connection = null;
        return { status: 409, body: { error: { code: "youtube_not_connected", message: "Not connected." } } };
      };
      await withPage(browser, origin, fixture, async (page) => {
        await page.getByRole("heading", { name: "Upload to YouTube", exact: true }).waitFor({ state: "visible" });
        await selectAudience(page);
        await page.getByRole("button", { name: "Start upload", exact: true }).click();
        await page.getByText("No YouTube channel is connected.", { exact: false }).first().waitFor({ state: "visible" });
        const text = await uploadText(page);
        assert.match(text, /No YouTube channel is connected\. Connect a channel in Setup Admin, then review and confirm the destination before uploading\./);
        assert.equal(await page.getByRole("heading", { name: "Upload to YouTube", exact: true }).count(), 0);
        assert.equal(fixture.state.postRequests.length, 1, "youtube_not_connected must not trigger a retry");
      });
    });

    await t.test("ambiguous transport failure keeps the submission locked even when status finds no job", async () => {
      const fixture = createFixture({ connection: CHANNEL_B, jobs: [] });
      fixture.state.postHandler = () => ({ abort: true });
      await withPage(browser, origin, fixture, async (page) => {
        await page.getByRole("heading", { name: "Upload to YouTube", exact: true }).waitFor({ state: "visible" });
        await selectAudience(page);
        await page.getByRole("button", { name: "Start upload", exact: true }).click();
        const check = page.getByRole("button", { name: "Check upload status", exact: true });
        await check.waitFor({ state: "visible" });
        assert.match(await uploadText(page), /We could not confirm whether the upload started\./);
        assert.equal(await page.getByRole("button", { name: "Start upload", exact: true }).isDisabled(), true);
        await check.click();
        await page.waitForFunction(() => {
          const button = Array.from(document.querySelectorAll("button")).find((candidate) => candidate.textContent?.trim() === "Check upload status");
          return button instanceof HTMLButtonElement && !button.disabled;
        });
        assert.equal(fixture.state.postRequests.length, 1, "ambiguous failure must not resubmit");
        assert.match(await uploadText(page), /We could not confirm whether the upload started\./);
        assert.equal(await page.getByRole("button", { name: "Start upload", exact: true }).isDisabled(), true);
      });
    });

    await t.test("lost response after insertion is recoverable through status check without unlocking", async () => {
      const fixture = createFixture({ connection: CHANNEL_B, jobs: [] });
      fixture.state.postHandler = (body, state) => {
        const created = makeJob("job-lost", state.connection, "pending");
        fixture.addJob({ ...created, asset_id: body.asset_id });
        return { status: 500, body: { error: { code: "internal_error", message: "Lost response fixture." } } };
      };
      await withPage(browser, origin, fixture, async (page) => {
        await page.getByRole("heading", { name: "Upload to YouTube", exact: true }).waitFor({ state: "visible" });
        await selectAudience(page);
        await page.getByRole("button", { name: "Start upload", exact: true }).click();
        const check = page.getByRole("button", { name: "Check upload status", exact: true });
        await check.waitFor({ state: "visible" });
        await check.click();
        await page.getByRole("heading", { name: "Current destination upload", exact: true }).waitFor({ state: "visible" });
        const text = await uploadText(page);
        assert.match(text, /Status: Queued/);
        assert.match(text, /We could not confirm whether the upload started\./);
        assert.equal(await page.getByRole("button", { name: "Start upload", exact: true }).isDisabled(), true);
        assert.equal(fixture.state.postRequests.length, 1);
      });
    });
  } finally {
    await browser.close();
    await server.close();
  }
});
