import { FormEvent, useCallback, useEffect, useRef, useState } from "react";
import { LatestRequestGate, apiRequest } from "./api-client";
import {
  AGENT_SCOPES,
  MAX_AGENT_RATE_LIMIT,
  MAX_AGENT_TOKEN_NAME_LENGTH,
  MIN_AGENT_RATE_LIMIT,
  agentPolicyDirty,
  formatAgentTimestamp,
  scopeLabel,
  tokenStatusLabel,
  validateRateLimitPerMinute,
  validateTokenName,
  validateTtlSeconds,
  type AgentAccessPolicy,
  type AgentAuditResponse,
  type AgentScope,
  type AgentTokenSummary,
  type AgentTokensResponse,
  type MintedAgentTokenResponse,
} from "./agent-access-contract";

interface OperatorSession {
  session: { roles: string[] };
}

export function AgentAccessPanel() {
  const [savedPolicy, setSavedPolicy] = useState<AgentAccessPolicy | null>(null);
  const [draftPolicy, setDraftPolicy] = useState<AgentAccessPolicy | null>(null);
  const [rateLimitRaw, setRateLimitRaw] = useState("60");
  const [tokens, setTokens] = useState<AgentTokenSummary[]>([]);
  const [audit, setAudit] = useState<AgentAuditResponse | null>(null);
  const [setupAdmin, setSetupAdmin] = useState(false);

  const [loaded, setLoaded] = useState(false);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [policyBusy, setPolicyBusy] = useState(false);
  const [mintBusy, setMintBusy] = useState(false);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [confirmRevokeId, setConfirmRevokeId] = useState<string | null>(null);

  const [tokenName, setTokenName] = useState("");
  const [selectedScopes, setSelectedScopes] = useState<AgentScope[]>(["read"]);
  const [ttlRaw, setTtlRaw] = useState("");
  const [mintedToken, setMintedToken] = useState<MintedAgentTokenResponse | null>(null);
  const [copied, setCopied] = useState(false);

  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const requestGate = useRef(new LatestRequestGate());

  const load = useCallback(async (preserveBanner: boolean = false): Promise<boolean> => {
    const req = requestGate.current.begin("agent-access");
    setLoading(true);
    setLoadError(null);
    if (!preserveBanner) {
      setError(null);
      setMessage(null);
    }
    try {
      const session = await apiRequest<OperatorSession>("/api/v1/auth/session");
      const isSetupAdmin = session.session.roles.includes("setup_admin");
      if (!isSetupAdmin) {
        if (!requestGate.current.accepts(req, "agent-access")) return false;
        setSetupAdmin(false);
        setSavedPolicy(null);
        setDraftPolicy(null);
        setTokens([]);
        setAudit(null);
        setLoaded(true);
        setLoading(false);
        return true;
      }

      const [nextPolicy, nextTokens, nextAudit] = await Promise.all([
        apiRequest<AgentAccessPolicy>("/api/v1/agent/policy"),
        apiRequest<AgentTokensResponse>("/api/v1/agent/tokens"),
        apiRequest<AgentAuditResponse>("/api/v1/agent/audit"),
      ]);
      if (!requestGate.current.accepts(req, "agent-access")) return false;
      setSetupAdmin(true);
      setSavedPolicy(nextPolicy);
      setDraftPolicy(nextPolicy);
      setRateLimitRaw(String(nextPolicy.rate_limit_per_minute));
      setTokens(nextTokens.tokens);
      setAudit(nextAudit);
      setLoaded(true);
      setLoading(false);
      return true;
    } catch (problem) {
      if (!requestGate.current.accepts(req, "agent-access")) return false;
      if (!preserveBanner) {
        setLoaded(false);
        setLoadError(problem instanceof Error ? problem.message : "Agent access settings could not be read.");
      } else {
        setError(problem instanceof Error ? problem.message : "Agent access settings could not be refreshed.");
      }
      setLoading(false);
      return false;
    }
  }, []);

  useEffect(() => {
    void load();
    return () => {
      requestGate.current.invalidate();
    };
  }, [load]);

  const parsedRateLimit = validateRateLimitPerMinute(rateLimitRaw);
  const policyDirty = agentPolicyDirty(savedPolicy, draftPolicy, rateLimitRaw);
  const policyBusyOrLocked = !setupAdmin || policyBusy || loading;

  const validatedTokenName = validateTokenName(tokenName);
  const validatedTtl = validateTtlSeconds(ttlRaw);

  async function savePolicy(event: FormEvent) {
    event.preventDefault();
    if (!setupAdmin || !draftPolicy || policyBusy) return;
    if (parsedRateLimit === null) {
      setError(`Rate limit must be a whole number from ${MIN_AGENT_RATE_LIMIT} to ${MAX_AGENT_RATE_LIMIT} requests per minute.`);
      return;
    }
    setPolicyBusy(true);
    setError(null);
    setMessage(null);
    try {
      const updated = await apiRequest<AgentAccessPolicy>("/api/v1/agent/policy", {
        method: "PUT",
        body: JSON.stringify({
          public_agents_enabled: draftPolicy.public_agents_enabled,
          ai_training_allowed: draftPolicy.ai_training_allowed,
          delegated_agents_enabled: draftPolicy.delegated_agents_enabled,
          rate_limit_per_minute: parsedRateLimit,
        }),
      });
      setSavedPolicy(updated);
      setDraftPolicy(updated);
      setRateLimitRaw(String(updated.rate_limit_per_minute));
      setMessage("Agent access policy saved.");
      await load(true);
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : "Agent access policy could not be saved.");
    } finally {
      setPolicyBusy(false);
    }
  }

  function toggleScope(scope: AgentScope) {
    setSelectedScopes((current) =>
      current.includes(scope) ? current.filter((item) => item !== scope) : [...current, scope],
    );
  }

  async function mintToken(event: FormEvent) {
    event.preventDefault();
    if (!setupAdmin || mintBusy) return;
    if (validatedTokenName === null) {
      setError(`Token name must be 1 to ${MAX_AGENT_TOKEN_NAME_LENGTH} characters.`);
      return;
    }
    if (selectedScopes.length === 0) {
      setError("Select at least one scope for the agent token.");
      return;
    }
    if (!validatedTtl.ok) {
      setError("Expiration must be a positive whole number of seconds, or left blank for no expiration.");
      return;
    }
    setMintBusy(true);
    setError(null);
    setMessage(null);
    setCopied(false);
    try {
      const payload: { name: string; scopes: AgentScope[]; ttl_seconds?: number } = {
        name: validatedTokenName,
        scopes: selectedScopes,
      };
      if (validatedTtl.value !== null) {
        payload.ttl_seconds = validatedTtl.value;
      }
      const created = await apiRequest<MintedAgentTokenResponse>("/api/v1/agent/tokens", {
        method: "POST",
        body: JSON.stringify(payload),
      });
      setMintedToken(created);
      setTokenName("");
      setTtlRaw("");
      setSelectedScopes(["read"]);
      setMessage(`Created agent token "${created.token.name}". Copy the bearer token now.`);
      await load(true);
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : "Agent token could not be created.");
    } finally {
      setMintBusy(false);
    }
  }

  async function copyMintedToken() {
    if (!mintedToken) return;
    try {
      await navigator.clipboard.writeText(mintedToken.bearer_token);
      setCopied(true);
      setMessage("Bearer token copied to clipboard.");
    } catch {
      setCopied(false);
      setError("Clipboard copy was unavailable. Select and copy the token manually above.");
    }
  }

  async function revokeToken(token: AgentTokenSummary) {
    if (!setupAdmin || revokingId !== null) return;
    setRevokingId(token.id);
    setError(null);
    setMessage(null);
    try {
      await apiRequest(`/api/v1/agent/tokens/${encodeURIComponent(token.id)}`, {
        method: "DELETE",
      });
      setConfirmRevokeId(null);
      setMessage(`Revoked agent token "${token.name}".`);
      await load(true);
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : "Agent token could not be revoked.");
    } finally {
      setRevokingId(null);
    }
  }

  return (
    <>
      <header className="page-header">
        <div>
          <p className="eyebrow">AI &amp; MCP access controls</p>
          <h1>Agent Access</h1>
          <p>
            Manage how public AI readers, training crawlers, and delegated MCP bearer tokens interact with this station.
            Delegated access stays off until a Setup Admin turns it on and mints a scoped token.
          </p>
        </div>
        <div className="header-actions">
          <button
            type="button"
            className="secondary"
            onClick={() => void load()}
            disabled={loading || policyBusy || mintBusy || revokingId !== null}
          >
            {loading ? "Refreshing…" : "Refresh"}
          </button>
        </div>
      </header>

      {loading && !loaded ? (
        <section className="panel" aria-live="polite">
          <div className="boot-line"><i /></div>
          <p className="muted">Reading agent access policy, delegated tokens, and audit records…</p>
        </section>
      ) : !loaded ? (
        <section className="panel">
          <p className="muted">Agent access settings could not be loaded from the station server.</p>
          {loadError && <div className="error-box" role="alert">{loadError}</div>}
          <button type="button" className="secondary" onClick={() => void load()}>Retry</button>
        </section>
      ) : !setupAdmin ? (
        <section className="panel">
          <div className="headend-warning" role="status">
            Read-only access. A Setup Admin account is required to view or change agent policy, delegated tokens, and audit logs.
          </div>
        </section>
      ) : (
        <div className="agent-layout">
          {error && <div className="error-box" role="alert">{error}</div>}
          {message && <div className="notice" role="status">{message}</div>}

          {mintedToken && (
            <section className="panel agent-token-reveal" aria-label="New bearer token">
              <div className="recovery-warning" role="alert">
                Save this bearer token now. It is shown once and cannot be retrieved again after you dismiss this box or leave the screen.
              </div>
              <div className="agent-token-reveal-row">
                <label htmlFor="minted-agent-bearer">Bearer token for {mintedToken.token.name}</label>
                <input
                  id="minted-agent-bearer"
                  className="agent-bearer-input"
                  type="text"
                  readOnly
                  value={mintedToken.bearer_token}
                  onFocus={(e) => e.currentTarget.select()}
                />
              </div>
              <div className="button-row">
                <button type="button" className="primary" onClick={() => void copyMintedToken()}>
                  {copied ? "Copied" : "Copy token"}
                </button>
                <button
                  type="button"
                  className="secondary"
                  onClick={() => {
                    setMintedToken(null);
                    setCopied(false);
                  }}
                >
                  Dismiss
                </button>
              </div>
            </section>
          )}

          <div className="split-grid agent-grid">
            <section className="panel">
              <div className="panel-head">
                <h2>Access policy</h2>
                <span className="count">
                  {draftPolicy?.delegated_agents_enabled ? "MCP enabled" : "MCP off"}
                </span>
              </div>
              <form className="agent-form" onSubmit={(e) => void savePolicy(e)}>
                <label className="switch-label agent-toggle">
                  <input
                    type="checkbox"
                    checked={draftPolicy?.public_agents_enabled ?? true}
                    disabled={policyBusyOrLocked}
                    onChange={(e) =>
                      setDraftPolicy((prev) =>
                        prev ? { ...prev, public_agents_enabled: e.target.checked } : prev,
                      )
                    }
                  />
                  <span>
                    <strong>Allow public agents</strong>
                    <small>Sets search=yes, ai-input=yes in /robots.txt when on (does not block /llms.txt or OpenAPI discovery).</small>
                  </span>
                </label>

                <label className="switch-label agent-toggle">
                  <input
                    type="checkbox"
                    checked={draftPolicy?.ai_training_allowed ?? false}
                    disabled={policyBusyOrLocked}
                    onChange={(e) =>
                      setDraftPolicy((prev) =>
                        prev ? { ...prev, ai_training_allowed: e.target.checked } : prev,
                      )
                    }
                  />
                  <span>
                    <strong>Allow AI training crawlers</strong>
                    <small>Sets ai-train=yes in /robots.txt when on. Ships off (ai-train=no) by default.</small>
                  </span>
                </label>

                <label className="switch-label agent-toggle">
                  <input
                    type="checkbox"
                    checked={draftPolicy?.delegated_agents_enabled ?? false}
                    disabled={policyBusyOrLocked}
                    onChange={(e) =>
                      setDraftPolicy((prev) =>
                        prev ? { ...prev, delegated_agents_enabled: e.target.checked } : prev,
                      )
                    }
                  />
                  <span>
                    <strong>Allow delegated agents (MCP)</strong>
                    <small>Enables POST /api/v1/agent/mcp for scoped Bearer tokens only.</small>
                  </span>
                </label>

                <label className="agent-field" htmlFor="agent-rate-limit">
                  <span>Rate limit (requests per minute per token)</span>
                  <input
                    id="agent-rate-limit"
                    type="number"
                    min={MIN_AGENT_RATE_LIMIT}
                    max={MAX_AGENT_RATE_LIMIT}
                    step={1}
                    required
                    disabled={policyBusyOrLocked}
                    value={rateLimitRaw}
                    onChange={(e) => setRateLimitRaw(e.target.value)}
                  />
                  <small>Allowed range: {MIN_AGENT_RATE_LIMIT} to {MAX_AGENT_RATE_LIMIT}.</small>
                </label>

                <div className="button-row">
                  <button
                    type="submit"
                    className="primary"
                    disabled={policyBusyOrLocked || !policyDirty || parsedRateLimit === null}
                  >
                    {policyBusy ? "Saving…" : "Save policy"}
                  </button>
                </div>
              </form>
            </section>

            <section className="panel">
              <div className="panel-head">
                <h2>Create bearer token</h2>
                <span className="count">{tokens.filter((t) => tokenStatusLabel(t) === "active").length} active</span>
              </div>
              <form className="agent-form" onSubmit={(e) => void mintToken(e)}>
                <label className="agent-field" htmlFor="agent-token-name">
                  <span>Token name</span>
                  <input
                    id="agent-token-name"
                    type="text"
                    required
                    maxLength={MAX_AGENT_TOKEN_NAME_LENGTH}
                    placeholder="e.g. Studio status helper"
                    disabled={mintBusy || loading}
                    value={tokenName}
                    onChange={(e) => setTokenName(e.target.value)}
                  />
                  <small>Up to {MAX_AGENT_TOKEN_NAME_LENGTH} characters.</small>
                </label>

                <fieldset className="agent-scopes" disabled={mintBusy || loading}>
                  <legend>Allowed scopes</legend>
                  {AGENT_SCOPES.map((scope) => (
                    <label key={scope} className="switch-label">
                      <input
                        type="checkbox"
                        checked={selectedScopes.includes(scope)}
                        onChange={() => toggleScope(scope)}
                      />
                      <span>{scopeLabel(scope)} (<code>{scope}</code>)</span>
                    </label>
                  ))}
                </fieldset>

                <label className="agent-field" htmlFor="agent-token-ttl">
                  <span>Expiration in seconds (optional)</span>
                  <input
                    id="agent-token-ttl"
                    type="number"
                    min={1}
                    step={1}
                    placeholder="Leave blank for no expiration"
                    disabled={mintBusy || loading}
                    value={ttlRaw}
                    onChange={(e) => setTtlRaw(e.target.value)}
                  />
                </label>

                <div className="button-row">
                  <button
                    type="submit"
                    className="primary"
                    disabled={mintBusy || loading || validatedTokenName === null || selectedScopes.length === 0 || !validatedTtl.ok}
                  >
                    {mintBusy ? "Creating…" : "Create token"}
                  </button>
                </div>
              </form>
            </section>
          </div>

          <section className="panel">
            <div className="panel-head">
              <h2>Delegated tokens</h2>
              <span className="count">{tokens.length} total</span>
            </div>
            {tokens.length === 0 ? (
              <p className="muted">No delegated agent tokens have been created yet.</p>
            ) : (
              <div className="reporting-table-wrap">
                <table className="reporting-table">
                  <thead>
                    <tr>
                      <th>Name</th>
                      <th>Token ID</th>
                      <th>Scopes</th>
                      <th>Created</th>
                      <th>Expires</th>
                      <th>Status</th>
                      <th>Action</th>
                    </tr>
                  </thead>
                  <tbody>
                    {tokens.map((token) => {
                      const status = tokenStatusLabel(token);
                      const isRevoking = revokingId === token.id;
                      const confirming = confirmRevokeId === token.id;
                      return (
                        <tr key={token.id}>
                          <td><strong>{token.name}</strong></td>
                          <td><code>{token.id}</code></td>
                          <td>{token.scopes.join(", ")}</td>
                          <td>{formatAgentTimestamp(token.created_at_unix_ms)}</td>
                          <td>{token.expires_at_unix_ms === null ? "Never" : formatAgentTimestamp(token.expires_at_unix_ms)}</td>
                          <td>
                            <span className={`pill pill-${status === "active" ? "good" : status === "revoked" ? "bad" : "active"}`}>
                              {status}
                            </span>
                          </td>
                          <td>
                            {status === "revoked" ? (
                              <span className="muted">Revoked</span>
                            ) : confirming ? (
                              <div className="button-row agent-revoke-confirm">
                                <button
                                  type="button"
                                  className="danger"
                                  disabled={isRevoking}
                                  onClick={() => void revokeToken(token)}
                                >
                                  {isRevoking ? "Revoking…" : "Confirm revoke"}
                                </button>
                                <button
                                  type="button"
                                  className="secondary"
                                  disabled={isRevoking}
                                  onClick={() => setConfirmRevokeId(null)}
                                >
                                  Cancel
                                </button>
                              </div>
                            ) : (
                              <button
                                type="button"
                                className="secondary agent-action-button"
                                disabled={revokingId !== null}
                                onClick={() => setConfirmRevokeId(token.id)}
                              >
                                Revoke
                              </button>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </section>

          <section className="panel">
            <div className="panel-head">
              <h2>Activity &amp; audit log</h2>
              <span className="count">{audit?.entries.length ?? 0} entries</span>
            </div>
            <dl className="agent-metrics">
              <div>
                <dt>Pings (in memory)</dt>
                <dd>{audit?.ping_count ?? 0}</dd>
                <small>Last ping: {formatAgentTimestamp(audit?.last_ping_unix_ms ?? null)}</small>
              </div>
              <div>
                <dt>Rejected calls</dt>
                <dd>{audit?.rejected_summary.total ?? 0}</dd>
                <small>
                  401 auth: {audit?.rejected_summary.auth_failed_401 ?? 0} · 401 revoked: {audit?.rejected_summary.revoked_401 ?? 0} · 401 expired: {audit?.rejected_summary.expired_401 ?? 0} · 403 off: {audit?.rejected_summary.disabled_403 ?? 0} · 429 rate: {audit?.rejected_summary.rate_limited_429 ?? 0}
                </small>
              </div>
              <div>
                <dt>Audit save failures</dt>
                <dd>{audit?.audit_persist_failures ?? 0}</dd>
                <small>Disk persistence errors since restart</small>
              </div>
            </dl>
            {(audit?.entries.length ?? 0) === 0 ? (
              <p className="muted">No authenticated MCP tool or API calls recorded yet.</p>
            ) : (
              <div className="reporting-table-wrap">
                <table className="reporting-table">
                  <thead>
                    <tr>
                      <th>Time</th>
                      <th>Token</th>
                      <th>Method</th>
                      <th>Target</th>
                      <th>Outcome</th>
                      <th>Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {audit?.entries.map((entry, idx) => (
                      <tr key={`${entry.timestamp_unix_ms}-${entry.target}-${idx}`}>
                        <td>{formatAgentTimestamp(entry.timestamp_unix_ms)}</td>
                        <td>{entry.token_name ?? entry.token_id ?? "—"}</td>
                        <td><code>{entry.method}</code></td>
                        <td><code>{entry.target}</code></td>
                        <td>{entry.outcome}</td>
                        <td>{entry.status_code}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>
        </div>
      )}
    </>
  );
}
