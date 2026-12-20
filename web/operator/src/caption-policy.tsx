import { useCallback, useEffect, useRef, useState } from "react";
import { LatestRequestGate, apiRequest } from "./api-client";
import { CaptionMode, captionPolicyMutationReason } from "./caption-policy-contract";

interface CaptionPolicy {
  channel_id: string;
  mode: CaptionMode;
  service_number: number;
  language: string;
  revision: number;
  created_at_unix_ms: number;
  updated_at_unix_ms: number;
  updated_by: string;
}

interface CaptionPolicyAudit {
  audit_id: string;
  channel_id: string;
  mode: CaptionMode;
  service_number: number;
  language: string;
  revision: number;
  actor: string;
  occurred_at_unix_ms: number;
}

interface CaptionPolicyAuthority {
  channel_id: string;
  policy: CaptionPolicy | null;
  audit: CaptionPolicyAudit[];
}

interface CaptionPolicyLoadState {
  channelId: string;
  status: "loading" | "loaded" | "error";
  error: string | null;
}

export function CaptionPolicyPanel({
  channelId,
  channelName,
  enabled,
}: {
  channelId: string;
  channelName: string;
  enabled: boolean;
}) {
  const [authority, setAuthority] = useState<CaptionPolicyAuthority | null>(null);
  const [loadState, setLoadState] = useState<CaptionPolicyLoadState>(() => ({ channelId, status: "loading", error: null }));
  const [mode, setMode] = useState<CaptionMode>("cea708");
  const [serviceNumber, setServiceNumber] = useState(1);
  const [language, setLanguage] = useState("en-US");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const requestGate = useRef(new LatestRequestGate());
  const activeChannel = useRef(channelId);
  activeChannel.current = channelId;

  const load = useCallback(async (): Promise<boolean> => {
    const request = requestGate.current.begin(channelId);
    setLoadState({ channelId, status: "loading", error: null });
    setError(null);
    setMessage(null);
    try {
      const next = await apiRequest<CaptionPolicyAuthority>(
        `/api/v1/channels/${encodeURIComponent(channelId)}/caption-policy`,
      );
      if (!requestGate.current.accepts(request, channelId)) return false;
      if (next.channel_id !== channelId) {
        setAuthority(null);
        setLoadState({ channelId, status: "error", error: "The caption policy response did not match this channel. Retry before saving." });
        return false;
      }
      setAuthority(next);
      if (next.policy) {
        setMode(next.policy.mode);
        setServiceNumber(next.policy.service_number);
        setLanguage(next.policy.language);
      } else {
        setMode("cea708");
        setServiceNumber(1);
        setLanguage("en-US");
      }
      setLoadState({ channelId, status: "loaded", error: null });
      return true;
    } catch (problem) {
      if (!requestGate.current.accepts(request, channelId)) return false;
      setAuthority(null);
      setLoadState({
        channelId,
        status: "error",
        error: problem instanceof Error ? problem.message : "Caption policy could not be read.",
      });
      return false;
    }
  }, [channelId]);

  useEffect(() => {
    setAuthority(null);
    setLoadState({ channelId, status: "loading", error: null });
    setError(null);
    setMessage(null);
    void load();
    return () => { requestGate.current.invalidate(); };
  }, [channelId, load]);

  const currentLoad = loadState.channelId === channelId ? loadState : { channelId, status: "loading" as const, error: null };
  const loading = currentLoad.status === "loading";
  const loaded = currentLoad.status === "loaded" && authority?.channel_id === channelId;
  const loadError = currentLoad.status === "error" ? currentLoad.error : null;
  const blockedReason = loaded ? captionPolicyMutationReason(enabled, serviceNumber, language) : null;

  async function save() {
    if (!loaded || busy || blockedReason || !authority || authority.channel_id !== channelId) return;
    const requestChannel = channelId;
    const expectedRevision = authority.policy?.revision ?? 0;
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      await apiRequest<CaptionPolicy>(
        `/api/v1/channels/${encodeURIComponent(requestChannel)}/caption-policy`,
        {
          method: "PUT",
          body: JSON.stringify({
            mode,
            service_number: serviceNumber,
            language,
            expected_revision: expectedRevision,
          }),
        },
      );
      if (activeChannel.current !== requestChannel) return;
      const refreshed = await load();
      if (activeChannel.current !== requestChannel) return;
      if (refreshed) {
        setMessage(
          mode === "cea708"
            ? "CEA-708 caption policy saved. The next worker start will load this authority."
            : "Caption transport disabled for the next worker start.",
        );
      }
    } catch (problem) {
      if (activeChannel.current === requestChannel) {
        setError(problem instanceof Error ? problem.message : "Caption policy could not be saved.");
      }
    } finally {
      setBusy(false);
    }
  }

  const statusClass = loading
    ? "caption-mode caption-mode-missing"
    : !loaded
      ? "caption-mode caption-mode-unavailable"
      : `caption-mode caption-mode-${authority.policy?.mode ?? "missing"}`;
  const statusLabel = loading
    ? "Reading authority…"
    : !loaded
      ? "Unavailable"
      : authority.policy
        ? `${authority.policy.mode === "cea708" ? "CEA-708" : "disabled"} · revision ${authority.policy.revision}`
        : "not configured";

  return <article className="panel caption-policy-panel">
    <div className="panel-head"><div><p className="eyebrow">Caption transport</p><h2>{channelName}</h2></div><span className={statusClass}>{statusLabel}</span></div>
    {loading ? <p className="muted" aria-live="polite">Reading caption policy authority for {channelName}…</p> : !loaded ? <>
      <p className="muted">Caption policy authority has not been confirmed for this channel. No browser defaults or writes are used while it is unavailable.</p>
      {loadError && <div className="error-box" role="alert">{loadError}</div>}
      <button className="secondary wide" onClick={() => void load()}>Retry caption policy</button>
    </> : <>
      <p className="muted">Set the server-authoritative embedded caption transport loaded when this channel worker starts. Caption cues remain separate timed program events.</p>
      <div className="caption-policy-fields">
        <label>Transport mode<select value={mode} onChange={(event) => { setMode(event.target.value as CaptionMode); setMessage(null); }} disabled={busy || enabled}><option value="cea708">CEA-708 embedded captions</option><option value="disabled">Disabled</option></select></label>
        <label>CEA-708 service<input type="number" min="1" max="63" step="1" value={serviceNumber} onChange={(event) => { setServiceNumber(Number(event.target.value)); setMessage(null); }} disabled={busy || enabled} /></label>
        <label>Language tag<input required minLength={2} maxLength={35} value={language} onChange={(event) => { setLanguage(event.target.value); setMessage(null); }} placeholder="en-US" disabled={busy || enabled} /></label>
      </div>
      {authority.policy && <dl className="caption-policy-authority"><div><dt>Current authority</dt><dd>{authority.policy.mode === "cea708" ? `Service ${authority.policy.service_number} · ${authority.policy.language}` : "Caption transport disabled"}</dd></div><div><dt>Last changed</dt><dd>{new Date(authority.policy.updated_at_unix_ms).toLocaleString()} · {authority.policy.updated_by}</dd></div><div><dt>Audit entries</dt><dd>{authority.audit.length}</dd></div></dl>}
      {blockedReason && <div className="headend-warning" role="status">{blockedReason}</div>}
      {error && <div className="error-box" role="alert">{error}</div>}
      {message && <div className="notice" role="status">{message}</div>}
      <button className="primary wide" disabled={busy || Boolean(blockedReason)} onClick={() => void save()}>{busy ? "Saving…" : enabled ? "Stop output to change" : "Save caption policy"}</button>
    </>}
  </article>;
}
