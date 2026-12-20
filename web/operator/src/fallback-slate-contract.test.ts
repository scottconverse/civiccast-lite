// @ts-nocheck
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { fallbackSlateMutationReason } from "./fallback-slate-contract.ts";

test("fallback slate changes require a stopped channel and ready managed image", () => {
  assert.match(fallbackSlateMutationReason(true, "ready") ?? "", /Stop/);
  assert.match(fallbackSlateMutationReason(false, "missing") ?? "", /verified/);
  assert.equal(fallbackSlateMutationReason(false, "ready"), null);
});

test("fallback slate reads fail closed before upload or save and ignore stale channels", () => {
  const panel = readFileSync(new URL("./fallback-slate.tsx", import.meta.url), "utf8");
  assert.match(panel, /const request = requestGate\.current\.begin\(channelId\);/);
  assert.match(panel, /if \(!requestGate\.current\.accepts\(request, channelId\)\) return false;/);
  assert.match(panel, /if \(nextAuthority\.channel_id !== channelId\) \{/);
  assert.match(panel, /Retry fallback slate/);
  assert.match(panel, /if \(!file \|\| !loaded \|\| busy\) return;/);
  assert.match(panel, /if \(!loaded \|\| busy \|\| !selectedImage \|\| blockedReason \|\| !authority \|\| authority\.channel_id !== channelId\) return;/);
  assert.match(panel, /const expectedRevision = authority\.selection\?\.revision \?\? 0;/);
  assert.match(panel, /\{loading \? <p className="muted" aria-live="polite">/);
  assert.match(panel, /return \(\) => \{ requestGate\.current\.invalidate\(\); \};/);
});
