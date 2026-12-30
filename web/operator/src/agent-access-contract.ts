export const AGENT_SCOPES = ["read", "schedule_read"] as const;
export type AgentScope = (typeof AGENT_SCOPES)[number];

export const MIN_AGENT_RATE_LIMIT = 1;
export const MAX_AGENT_RATE_LIMIT = 600;
export const MAX_AGENT_TOKEN_NAME_LENGTH = 80;

export interface AgentAccessPolicy {
  public_agents_enabled: boolean;
  ai_training_allowed: boolean;
  delegated_agents_enabled: boolean;
  rate_limit_per_minute: number;
}

export interface AgentTokenSummary {
  id: string;
  name: string;
  scopes: string[];
  created_at_unix_ms: number;
  expires_at_unix_ms: number | null;
  revoked_at_unix_ms: number | null;
  created_by: string;
}

export interface AgentTokensResponse {
  tokens: AgentTokenSummary[];
}

export interface MintedAgentTokenResponse {
  token: AgentTokenSummary;
  bearer_token: string;
}

export interface AgentAuditEntry {
  timestamp_unix_ms: number;
  token_id: string | null;
  token_name: string | null;
  method: string;
  target: string;
  outcome: string;
  status_code: number;
}

export interface RejectedCallSummary {
  total: number;
  disabled_403: number;
  auth_failed_401: number;
  revoked_401: number;
  expired_401: number;
  rate_limited_429: number;
  last_rejected_unix_ms: number | null;
}

export interface AgentAuditResponse {
  entries: AgentAuditEntry[];
  rejected_summary: RejectedCallSummary;
  ping_count: number;
  last_ping_unix_ms: number | null;
  audit_persist_failures: number;
}

export function validateRateLimitPerMinute(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number.parseInt(trimmed, 10);
  if (!Number.isSafeInteger(parsed)) return null;
  if (parsed < MIN_AGENT_RATE_LIMIT || parsed > MAX_AGENT_RATE_LIMIT) return null;
  return parsed;
}

export function validateTokenName(raw: string): string | null {
  const trimmed = raw.trim();
  const len = Array.from(trimmed).length;
  if (len < 1 || len > MAX_AGENT_TOKEN_NAME_LENGTH) return null;
  return trimmed;
}

export const MAX_AGENT_TTL_SECONDS = 315_360_000;

export function validateTtlSeconds(raw: string): { ok: true; value: number | null } | { ok: false } {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: true, value: null };
  if (!/^\d+$/.test(trimmed)) return { ok: false };
  const parsed = Number.parseInt(trimmed, 10);
  if (!Number.isSafeInteger(parsed) || parsed < 1 || parsed > MAX_AGENT_TTL_SECONDS) return { ok: false };
  return { ok: true, value: parsed };
}

export function agentPolicyDirty(
  saved: AgentAccessPolicy | null,
  draft: AgentAccessPolicy | null,
  rateLimitRaw: string,
): boolean {
  if (!saved || !draft) return false;
  const parsedLimit = validateRateLimitPerMinute(rateLimitRaw);
  if (parsedLimit === null) return true;
  return (
    saved.public_agents_enabled !== draft.public_agents_enabled ||
    saved.ai_training_allowed !== draft.ai_training_allowed ||
    saved.delegated_agents_enabled !== draft.delegated_agents_enabled ||
    saved.rate_limit_per_minute !== parsedLimit
  );
}

export function tokenStatusLabel(token: AgentTokenSummary, nowMs: number = Date.now()): "active" | "revoked" | "expired" {
  if (token.revoked_at_unix_ms !== null) return "revoked";
  if (token.expires_at_unix_ms !== null && nowMs >= token.expires_at_unix_ms) return "expired";
  return "active";
}

export function scopeLabel(scope: string): string {
  if (scope === "read") return "Station read";
  if (scope === "schedule_read") return "Schedule read";
  return scope;
}

export function formatAgentTimestamp(milliseconds: number | null): string {
  if (milliseconds === null || !Number.isFinite(milliseconds) || milliseconds <= 0) return "None";
  return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(milliseconds);
}
