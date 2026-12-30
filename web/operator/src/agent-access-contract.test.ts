// @ts-nocheck
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  agentPolicyDirty,
  tokenStatusLabel,
  validateRateLimitPerMinute,
  validateTokenName,
  validateTtlSeconds,
} from "./agent-access-contract.ts";

test("validateRateLimitPerMinute enforces 1..=600 integer bounds", () => {
  assert.equal(validateRateLimitPerMinute("1"), 1);
  assert.equal(validateRateLimitPerMinute("60"), 60);
  assert.equal(validateRateLimitPerMinute("600"), 600);
  assert.equal(validateRateLimitPerMinute("0"), null);
  assert.equal(validateRateLimitPerMinute("601"), null);
  assert.equal(validateRateLimitPerMinute("-5"), null);
  assert.equal(validateRateLimitPerMinute("12.5"), null);
  assert.equal(validateRateLimitPerMinute("abc"), null);
});

test("validateTokenName and validateTtlSeconds reject invalid inputs", () => {
  assert.equal(validateTokenName("  Studio helper  "), "Studio helper");
  assert.equal(validateTokenName("   "), null);
  assert.equal(validateTokenName("x".repeat(81)), null);
  assert.deepEqual(validateTtlSeconds(""), { ok: true, value: null });
  assert.deepEqual(validateTtlSeconds("3600"), { ok: true, value: 3600 });
  assert.deepEqual(validateTtlSeconds("0"), { ok: false });
  assert.deepEqual(validateTtlSeconds("nope"), { ok: false });
});

test("agentPolicyDirty and tokenStatusLabel reflect state transitions", () => {
  const base = {
    public_agents_enabled: true,
    ai_training_allowed: false,
    delegated_agents_enabled: false,
    rate_limit_per_minute: 60,
  };
  assert.equal(agentPolicyDirty(base, base, "60"), false);
  assert.equal(agentPolicyDirty(base, { ...base, ai_training_allowed: true }, "60"), true);
  assert.equal(agentPolicyDirty(base, base, "90"), true);
  assert.equal(agentPolicyDirty(base, base, "0"), true);

  assert.equal(
    tokenStatusLabel(
      {
        id: "a",
        name: "t",
        scopes: ["read"],
        created_at_unix_ms: 1000,
        expires_at_unix_ms: null,
        revoked_at_unix_ms: null,
        created_by: "u",
      },
      2000,
    ),
    "active",
  );
  assert.equal(
    tokenStatusLabel(
      {
        id: "a",
        name: "t",
        scopes: ["read"],
        created_at_unix_ms: 1000,
        expires_at_unix_ms: 1500,
        revoked_at_unix_ms: null,
        created_by: "u",
      },
      2000,
    ),
    "expired",
  );
  assert.equal(
    tokenStatusLabel(
      {
        id: "a",
        name: "t",
        scopes: ["read"],
        created_at_unix_ms: 1000,
        expires_at_unix_ms: null,
        revoked_at_unix_ms: 1800,
        created_by: "u",
      },
      2000,
    ),
    "revoked",
  );
});

test("AgentAccessPanel keeps setup_admin gating, accessible roles, and ephemeral bearer tokens", () => {
  const src = readFileSync(new URL("./agent-access.tsx", import.meta.url), "utf8");
  assert.match(src, /LatestRequestGate/);
  assert.match(src, /setup_admin/);
  assert.match(src, /role="alert"/);
  assert.match(src, /role="status"/);
  assert.doesNotMatch(src, /localStorage|sessionStorage/);
  assert.match(src, /Confirm revoke/);
  assert.match(src, /\/api\/v1\/agent\/policy/);
  assert.match(src, /\/api\/v1\/agent\/tokens/);
  assert.match(src, /\/api\/v1\/agent\/audit/);
});
