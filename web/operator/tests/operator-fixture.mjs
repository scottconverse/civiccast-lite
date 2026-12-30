import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const OPERATOR_CSP =
  "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

export const FIXTURE_USERNAME = "fixture-operator";
export const FIXTURE_PASSWORD = "fixture-only-password-123";
export const FIXTURE_WRONG_PASSWORD = "fixture-wrong-password-123";
export const FIXTURE_SOURCE_PATH = String.raw`C:\Fixture Media\Council Meeting.mp4`;

const ACCOUNT_ID = "22222222-2222-4222-8222-222222222222";
const CHANNEL_ID = "11111111-1111-4111-8111-111111111111";
const LIVE_SOURCE_ID = "55555555-5555-4555-8555-555555555555";
const STATION_ID = "33333333-3333-4333-8333-333333333333";
const FIXED_TIME = 1797724800000;

const SESSION = {
  account_id: ACCOUNT_ID,
  username: FIXTURE_USERNAME,
  display_name: "Fixture Operator",
  roles: ["setup_admin", "meeting_operator"],
  absolute_expires_at_unix_ms: 4102444800000,
};

const STATION = {
  station_id: STATION_ID,
  display_name: "Fixture Broadcast Station",
  timezone: "America/Denver",
  revision: 1,
};

const CHANNEL = {
  channel_id: CHANNEL_ID,
  display_name: "Fixture Council Channel",
  output_profile: "proof-360p30",
  output_sinks: [],
  enabled: true,
};

const DASHBOARD = {
  total_assets: 0,
  ready_count: 0,
  processing_count: 0,
  missing_count: 0,
  rejected_count: 0,
  pending_ingest_count: 0,
  running_ingest_count: 0,
  awaiting_transcode_ingest_count: 0,
  failed_ingest_count: 0,
  pending_transcode_count: 0,
  running_transcode_count: 0,
  failed_transcode_count: 0,
  by_asset: [],
  ingest_jobs: [],
  transcode_jobs: [],
};

const OUTPUT_PROFILES = [
  {
    profile_id: "proof-360p30",
    display_name: "Proof 360p30",
    intended_use: "Proof output",
    width: 640,
    height: 360,
    frame_rate_numerator: 30,
    frame_rate_denominator: 1,
    interlaced: false,
    video_bitrate_bps: 1000000,
    audio_bitrate_bps: 128000,
    transport_bitrate_bps: 1200000,
    audio_sample_rate_hz: 48000,
    loudness_target_lufs: -23.0,
  },
];

const RUNTIME = {
  generated_at_unix_ms: FIXED_TIME,
  color: "green",
  label: "Ready to air",
  operator_message: "Deterministic fixture runtime is healthy.",
  channels: [],
  active_critical_alerts: 0,
  active_warning_alerts: 0,
};

const UPDATE_STATUS = {
  configured: false,
  current_version: "0.1.0.0-fixture",
  source_commit: "fixture-bundle",
  release_channel: null,
  feed_origin: null,
  latest_check: null,
  staged_package: null,
  prepared_slot: null,
  maintenance: null,
  next_step: "Fixture release source is not configured.",
};

const LIVE_SOURCE = {
  source_id: LIVE_SOURCE_ID,
  channel_id: CHANNEL_ID,
  label: "Fixture Chamber Feed",
  enabled: true,
  endpoint: { UdpMpegTs: { bind_ip: "127.0.0.1", port: 51000 } },
  revision: 1,
};

const SECURITY_HEADERS = {
  "Cache-Control": "no-store",
  Pragma: "no-cache",
  "X-Content-Type-Options": "nosniff",
  "Referrer-Policy": "no-referrer",
  "Content-Security-Policy": OPERATOR_CSP,
};

function initialState() {
  return {
    authenticated: false,
    authStatusUnavailable: false,
    logoutFailure: false,
    roles: [...SESSION.roles],
    loginAttempts: [],
    ingestFailure: null,
    ingestRequests: [],
    liveAuthorityRevision: 1,
    liveSession: null,
    liveAudit: [],
    liveTransitions: [],
    agentPolicy: {
      public_agents_enabled: true,
      ai_training_allowed: false,
      delegated_agents_enabled: false,
      rate_limit_per_minute: 60,
    },
    agentTokens: [],
    agentAuditEntries: [
      {
        timestamp_unix_ms: FIXED_TIME,
        token_id: "seedtok01",
        token_name: "Seeded Reader",
        method: "POST",
        target: "mcp:tool:station_health",
        outcome: "ok",
        status_code: 200,
      },
    ],
    agentRejectedSummary: {
      total: 3,
      disabled_403: 1,
      auth_failed_401: 1,
      revoked_401: 0,
      expired_401: 0,
      rate_limited_429: 1,
      last_rejected_unix_ms: FIXED_TIME,
    },
    agentPingCount: 42,
    staticRequests: [],
    unhandledRequests: [],
  };
}

async function readJson(request) {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const text = Buffer.concat(chunks).toString("utf8");
  return text ? JSON.parse(text) : {};
}

export async function startOperatorFixture() {
  const here = dirname(fileURLToPath(import.meta.url));
  const dist = resolve(here, "..", "dist");
  const [indexHtml, operatorJs, operatorCss] = await Promise.all([
    readFile(resolve(dist, "index.html")),
    readFile(resolve(dist, "operator.js")),
    readFile(resolve(dist, "operator.css")),
  ]);
  const assets = { indexHtml, operatorJs, operatorCss };
  const state = initialState();

  function sendBytes(response, requestMethod, status, body, contentType, extraHeaders = {}) {
    const payload = Buffer.isBuffer(body) ? body : Buffer.from(body ?? "", "utf8");
    const headers = { ...SECURITY_HEADERS, ...extraHeaders };
    if (contentType) headers["Content-Type"] = contentType;
    headers["Content-Length"] = String(payload.length);
    response.writeHead(status, headers);
    response.end(requestMethod === "HEAD" ? undefined : payload);
  }

  function sendJson(response, requestMethod, status, value) {
    sendBytes(response, requestMethod, status, JSON.stringify(value), "application/json; charset=utf-8");
  }

  function sendNoContent(response, status = 204) {
    response.writeHead(status, SECURITY_HEADERS);
    response.end();
  }

  function unhandled(response, requestMethod, pathname) {
    state.unhandledRequests.push({ method: requestMethod, path: pathname });
    sendJson(response, requestMethod, 404, { detail: `Fixture route not implemented: ${pathname}` });
  }

  function appendLiveAudit(session, nextState, detail = null) {
    state.liveAudit.push({
      audit_id: `66666666-6666-4666-8666-${String(state.liveAudit.length + 1).padStart(12, "0")}`,
      session_id: session.session_id,
      channel_id: session.channel_id,
      source_id: session.source_id,
      operator_id: ACCOUNT_ID,
      state: nextState,
      occurred_at_unix_ms: FIXED_TIME + state.liveAudit.length * 1000,
      detail,
    });
  }

  function setLiveState(session, nextState, detail = null) {
    session.state = nextState;
    if (nextState === "on_air" && session.taken_at_unix_ms === null) session.taken_at_unix_ms = FIXED_TIME + 5000;
    if (nextState === "completed" && session.returned_at_unix_ms === null) session.returned_at_unix_ms = FIXED_TIME + 8000;
    appendLiveAudit(session, nextState, detail);
  }

  async function handleApi(request, response, requestUrl) {
    const method = request.method ?? "GET";
    const { pathname } = requestUrl;

    if (pathname === "/api/v1/auth/status" && method === "GET") {
      if (state.authStatusUnavailable) return sendBytes(response, method, 503, "Service unavailable", "text/plain; charset=utf-8");
      if (!state.authenticated) return sendJson(response, method, 200, { schema_version: 1, state: "login_required" });
      return sendJson(response, method, 200, { schema_version: 1, state: "authenticated", session: { ...SESSION, roles: state.roles } });
    }

    if (pathname === "/api/v1/auth/login" && method === "POST") {
      const body = await readJson(request).catch(() => ({}));
      const ok = body.username === FIXTURE_USERNAME && body.password === FIXTURE_PASSWORD;
      state.loginAttempts.push({ username: body.username ?? "", ok });
      if (!ok) {
        return sendJson(response, method, 401, {
          detail: "Invalid fixture username or password.",
          error: { code: "invalid_credentials", message: "Invalid fixture username or password." },
        });
      }
      state.authenticated = true;
      return sendJson(response, method, 200, { session: { ...SESSION, roles: state.roles } });
    }

    if (pathname === "/api/v1/auth/session" && method === "GET") {
      if (!state.authenticated) return sendJson(response, method, 401, { detail: "Fixture sign in required." });
      return sendJson(response, method, 200, { session: { ...SESSION, roles: state.roles } });
    }

    if (pathname === "/api/v1/auth/logout" && method === "POST") {
      if (state.logoutFailure) return sendJson(response, method, 500, { detail: "Sign-out service temporarily unavailable." });
      state.authenticated = false;
      return sendJson(response, method, 200, {});
    }

    if (!state.authenticated) return sendJson(response, method, 401, { detail: "Fixture sign in required." });

    if (pathname === "/api/v1/station" && method === "GET") return sendJson(response, method, 200, STATION);
    if (pathname === "/api/v1/assets/readiness-dashboard" && method === "GET") return sendJson(response, method, 200, DASHBOARD);
    if (pathname === "/api/v1/catalog/assets" && method === "GET") {
      return sendJson(response, method, 200, { records: [], next_after_asset_sha256: null });
    }
    if (pathname === "/api/v1/channels" && method === "GET") return sendJson(response, method, 200, [CHANNEL]);
    if (pathname === "/api/v1/output-profiles" && method === "GET") return sendJson(response, method, 200, OUTPUT_PROFILES);
    if (pathname === "/api/v1/system-resources/latest" && method === "GET") return sendJson(response, method, 200, null);
    if (pathname === "/api/v1/updates/status" && method === "GET") return sendJson(response, method, 200, UPDATE_STATUS);
    if (pathname === "/api/v1/runtime-safe-to-air" && method === "GET") return sendJson(response, method, 200, RUNTIME);

    if (pathname === "/api/v1/agent/policy" && method === "GET") {
      if (!state.roles.includes("setup_admin")) return sendJson(response, method, 403, { detail: "SetupAdmin role required." });
      return sendJson(response, method, 200, state.agentPolicy);
    }
    if (pathname === "/api/v1/agent/policy" && method === "PUT") {
      if (!state.roles.includes("setup_admin")) return sendJson(response, method, 403, { detail: "SetupAdmin role required." });
      const body = await readJson(request).catch(() => null);
      if (!body || typeof body !== "object") return sendJson(response, method, 400, { detail: "Invalid JSON." });
      const next = { ...state.agentPolicy };
      if (typeof body.public_agents_enabled === "boolean") next.public_agents_enabled = body.public_agents_enabled;
      if (typeof body.ai_training_allowed === "boolean") next.ai_training_allowed = body.ai_training_allowed;
      if (typeof body.delegated_agents_enabled === "boolean") next.delegated_agents_enabled = body.delegated_agents_enabled;
      if (typeof body.rate_limit_per_minute === "number") {
        if (body.rate_limit_per_minute < 1 || body.rate_limit_per_minute > 600) {
          return sendJson(response, method, 422, { detail: "rate_limit_per_minute must be between 1 and 600." });
        }
        next.rate_limit_per_minute = body.rate_limit_per_minute;
      }
      state.agentPolicy = next;
      return sendJson(response, method, 200, state.agentPolicy);
    }
    if (pathname === "/api/v1/agent/tokens" && method === "GET") {
      if (!state.roles.includes("setup_admin")) return sendJson(response, method, 403, { detail: "SetupAdmin role required." });
      return sendJson(response, method, 200, { tokens: state.agentTokens });
    }
    if (pathname === "/api/v1/agent/tokens" && method === "POST") {
      if (!state.roles.includes("setup_admin")) return sendJson(response, method, 403, { detail: "SetupAdmin role required." });
      const body = await readJson(request).catch(() => ({}));
      const id = `tok${String(state.agentTokens.length + 1).padStart(13, "0")}`;
      const token = {
        id,
        name: String(body.name ?? "").trim(),
        scopes: Array.isArray(body.scopes) && body.scopes.length > 0 ? body.scopes : ["read"],
        created_at_unix_ms: FIXED_TIME,
        expires_at_unix_ms: typeof body.ttl_seconds === "number" ? FIXED_TIME + body.ttl_seconds * 1000 : null,
        revoked_at_unix_ms: null,
        created_by: ACCOUNT_ID,
      };
      state.agentTokens.push(token);
      return sendJson(response, method, 201, { token, bearer_token: `ccl_agent_${id}.fixtureSecretValue123456` });
    }
    if (pathname.startsWith("/api/v1/agent/tokens/") && method === "DELETE") {
      if (!state.roles.includes("setup_admin")) return sendJson(response, method, 403, { detail: "SetupAdmin role required." });
      const tokenId = pathname.slice("/api/v1/agent/tokens/".length);
      const token = state.agentTokens.find((item) => item.id === tokenId);
      if (!token) return sendJson(response, method, 404, { detail: "Agent token not found." });
      token.revoked_at_unix_ms = FIXED_TIME + 1000;
      return sendJson(response, method, 200, { token });
    }
    if (pathname === "/api/v1/agent/audit" && method === "GET") {
      if (!state.roles.includes("setup_admin")) return sendJson(response, method, 403, { detail: "SetupAdmin role required." });
      return sendJson(response, method, 200, {
        entries: state.agentAuditEntries,
        rejected_summary: state.agentRejectedSummary,
        ping_count: state.agentPingCount,
        last_ping_unix_ms: FIXED_TIME,
        audit_persist_failures: 0,
      });
    }

    if (
      method === "GET" &&
      [
        "/api/v1/self-tests",
        "/api/v1/self-test-schedules",
        "/api/v1/alerts",
        "/api/v1/alert-channels",
        "/api/v1/alert-deliveries",
        "/api/v1/alert-rules",
        "/api/v1/headend-profiles",
      ].includes(pathname)
    ) {
      return sendJson(response, method, 200, []);
    }

    if (pathname === "/api/v1/assets/ingest" && method === "POST") {
      const body = await readJson(request).catch(() => ({}));
      if (state.ingestFailure) {
        const failure = state.ingestFailure;
        state.ingestRequests.push({ body, status: failure.status });
        return sendJson(response, method, failure.status, { detail: failure.detail });
      }
      const job = {
        job_id: body.job_id ?? "44444444-4444-4444-8444-444444444444",
        source_path: body.source_path ?? "",
        status: "pending",
        progress_percent: 0,
        error_detail: null,
        asset_id: null,
        attempts: 0,
      };
      state.ingestRequests.push({ body, status: 200 });
      return sendJson(response, method, 200, job);
    }

    if (pathname === "/api/v1/cg/templates" && method === "GET") return sendJson(response, method, 200, []);
    if (pathname === "/api/v1/cg/feeds" && method === "GET") return sendJson(response, method, 200, []);
    if (pathname === "/api/v1/cg/feed-items" && method === "GET") {
      return sendJson(response, method, 200, {
        channel_id: requestUrl.searchParams.get("channel_id") ?? CHANNEL_ID,
        as_of_unix_ms: FIXED_TIME,
        feeds: [],
      });
    }
    if (pathname === "/api/v1/cg/bulletins" && method === "GET") return sendJson(response, method, 200, []);
    if (pathname === "/api/v1/cg/audit" && method === "GET") return sendJson(response, method, 200, []);
    if (pathname === "/api/v1/cg/images" && method === "GET") return sendJson(response, method, 200, []);
    if (pathname === "/api/v1/cg/board" && method === "GET") {
      return sendJson(response, method, 404, { detail: "No CG board is configured in this fixture." });
    }
    if (pathname === "/api/v1/cg/zones" && method === "GET") return sendJson(response, method, 200, []);

    if (pathname === `/api/v1/channels/${CHANNEL_ID}/live-sources` && method === "GET") {
      return sendJson(response, method, 200, [LIVE_SOURCE]);
    }
    if (pathname === `/api/v1/channels/${CHANNEL_ID}/live-authority` && method === "GET") {
      return sendJson(response, method, 200, { channel_id: CHANNEL_ID, authority_revision: state.liveAuthorityRevision });
    }
    if (pathname === `/api/v1/channels/${CHANNEL_ID}/active-live-takeover` && method === "GET") {
      const active = state.liveSession && !["completed", "failed"].includes(state.liveSession.state)
        ? state.liveSession
        : null;
      return sendJson(response, method, 200, active);
    }

    if (pathname === "/api/v1/live-takeovers" && method === "POST") {
      const body = await readJson(request).catch(() => ({}));
      if ((body.expected_authority_revision ?? null) !== state.liveAuthorityRevision) {
        return sendJson(response, method, 409, { detail: "Fixture authority revision changed." });
      }
      state.liveAuthorityRevision += 1;
      const session = {
        session_id: body.session_id,
        channel_id: body.channel_id,
        source_id: body.source_id,
        source_revision: LIVE_SOURCE.revision,
        authority_revision: state.liveAuthorityRevision,
        operator_id: ACCOUNT_ID,
        reason: body.reason ?? null,
        requested_at_unix_ms: FIXED_TIME,
        expires_at_unix_ms: body.expires_at_unix_ms ?? FIXED_TIME + 300000,
        taken_at_unix_ms: null,
        returned_at_unix_ms: null,
        state: "arming",
        failure_detail: null,
      };
      state.liveSession = session;
      state.liveTransitions.push("arm");
      appendLiveAudit(session, "arming", "Fixture arm request accepted.");
      return sendJson(response, method, 201, session);
    }

    const liveMatch = pathname.match(/^\/api\/v1\/live-takeovers\/([^/]+)(?:\/(take|return|audit))?$/);
    if (liveMatch) {
      const sessionId = liveMatch[1];
      const action = liveMatch[2] ?? null;
      if (!state.liveSession || state.liveSession.session_id !== sessionId) {
        return sendJson(response, method, 404, { detail: "Fixture takeover session not found." });
      }
      const session = state.liveSession;

      if (action === "audit" && method === "GET") {
        return sendJson(response, method, 200, state.liveAudit.filter((event) => event.session_id === sessionId));
      }

      if (action === "take" && method === "POST") {
        const body = await readJson(request).catch(() => ({}));
        if (session.state !== "armed") return sendJson(response, method, 409, { detail: "Fixture session is not armed." });
        if (body.expected_authority_revision !== session.authority_revision) {
          return sendJson(response, method, 409, { detail: "Fixture authority revision changed." });
        }
        session.authority_revision += 1;
        state.liveAuthorityRevision = session.authority_revision;
        state.liveTransitions.push("take");
        setLiveState(session, "take_requested", "Fixture Take Live command accepted.");
        return sendJson(response, method, 200, session);
      }

      if (action === "return" && method === "POST") {
        const body = await readJson(request).catch(() => ({}));
        if (session.state !== "on_air") return sendJson(response, method, 409, { detail: "Fixture session is not on air." });
        if (body.expected_authority_revision !== session.authority_revision) {
          return sendJson(response, method, 409, { detail: "Fixture authority revision changed." });
        }
        session.authority_revision += 1;
        state.liveAuthorityRevision = session.authority_revision;
        state.liveTransitions.push("return");
        setLiveState(session, "return_requested", "Fixture return command accepted.");
        return sendJson(response, method, 200, session);
      }

      if (action === null && method === "GET") {
        if (session.state === "arming") setLiveState(session, "armed", "Fixture worker armed the source.");
        else if (session.state === "take_requested") setLiveState(session, "on_air", "Fixture worker is on air.");
        else if (session.state === "return_requested") setLiveState(session, "completed", "Fixture schedule authority restored.");
        return sendJson(response, method, 200, session);
      }
    }

    return unhandled(response, method, pathname);
  }

  const server = createServer(async (request, response) => {
    const method = request.method ?? "GET";
    const requestUrl = new URL(request.url ?? "/", "http://127.0.0.1");
    const { pathname } = requestUrl;

    try {
      if ((method === "GET" || method === "HEAD") && pathname === "/favicon.ico") {
        return sendNoContent(response);
      }

      const staticAsset = pathname === "/" || pathname === "/index.html"
        ? { body: assets.indexHtml, type: "text/html; charset=utf-8" }
        : pathname === "/operator.js"
          ? { body: assets.operatorJs, type: "text/javascript; charset=utf-8" }
          : pathname === "/operator.css"
            ? { body: assets.operatorCss, type: "text/css; charset=utf-8" }
            : null;

      if (staticAsset && (method === "GET" || method === "HEAD")) {
        state.staticRequests.push({
          method,
          path: pathname,
          status: 200,
          csp: OPERATOR_CSP,
        });
        return sendBytes(response, method, 200, staticAsset.body, staticAsset.type);
      }

      if (pathname.startsWith("/api/")) {
        return await handleApi(request, response, requestUrl);
      }

      return unhandled(response, method, pathname);
    } catch (error) {
      state.unhandledRequests.push({
        method,
        path: pathname,
        error: error instanceof Error ? error.message : String(error),
      });
      if (!response.headersSent) {
        return sendJson(response, method, 500, { detail: "Fixture internal error." });
      }
      response.destroy();
    }
  });

  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("Fixture server did not bind to a TCP port.");
  const origin = `http://127.0.0.1:${address.port}`;

  return {
    origin,
    state,
    reset() {
      Object.assign(state, initialState());
    },
    async close() {
      await new Promise((resolveClose, rejectClose) => {
        server.close((error) => (error ? rejectClose(error) : resolveClose()));
      });
    },
  };
}
