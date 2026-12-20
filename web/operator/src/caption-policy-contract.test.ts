// @ts-nocheck
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { captionPolicyMutationReason, isCaptionLanguage } from "./caption-policy-contract.ts";

test("caption policy changes require a stopped channel and bounded service metadata", () => {
  assert.match(captionPolicyMutationReason(true, 1, "en-US") ?? "", /Stop/);
  assert.match(captionPolicyMutationReason(false, 0, "en-US") ?? "", /service/i);
  assert.match(captionPolicyMutationReason(false, 1, "not a language") ?? "", /language/i);
  assert.equal(captionPolicyMutationReason(false, 1, "en-US"), null);
});

test("caption language accepts bounded BCP-47-shaped values", () => {
  assert.equal(isCaptionLanguage("en"), true);
  assert.equal(isCaptionLanguage("en-US"), true);
  assert.equal(isCaptionLanguage("zh-Hant-TW"), true);
  assert.equal(isCaptionLanguage("en--US"), false);
  assert.equal(isCaptionLanguage("1n-US"), false);
  assert.equal(isCaptionLanguage("en US"), false);
});

test("caption policy authority fails closed before reads succeed and ignores stale channels", () => {
  const panel = readFileSync(new URL("./caption-policy.tsx", import.meta.url), "utf8");
  assert.match(panel, /const request = requestGate\.current\.begin\(channelId\);/);
  assert.match(panel, /if \(!requestGate\.current\.accepts\(request, channelId\)\) return false;/);
  assert.match(panel, /if \(next\.channel_id !== channelId\) \{/);
  assert.match(panel, /status: "error"/);
  assert.match(panel, /Retry caption policy/);
  assert.match(panel, /if \(!loaded \|\| busy \|\| blockedReason \|\| !authority \|\| authority\.channel_id !== channelId\) return;/);
  assert.match(panel, /const expectedRevision = authority\.policy\?\.revision \?\? 0;/);
  assert.match(panel, /const refreshed = await load\(\);/);
  assert.match(panel, /if \(refreshed\) \{/);
  assert.match(panel, /\{loading \? <p className="muted" aria-live="polite">/);
  assert.match(panel, /disabled=\{busy \|\| Boolean\(blockedReason\)\}/);
  assert.match(panel, /return \(\) => \{ requestGate\.current\.invalidate\(\); \};/);
  assert.doesNotMatch(panel, /expected_revision: authority\?\.policy\?\.revision \?\? 0/);
});
