import { FormEvent, useEffect, useRef, useState } from "react";
import { LatestRequestGate, apiRequest } from "./api-client";

interface Channel { channel_id: string; display_name: string }

interface Progress {
  rtmp_configured: boolean;
  rtmp_last_progress_unix: number | null;
  portal_last_progress_unix: number | null;
}

function observed(time: number | null) {
  if (time === null) return "Awaiting output";
  return Date.now() / 1000 - time < 15 ? "Sending" : "Last sent " + new Date(time * 1000).toLocaleTimeString();
}

export function DistributionPanel({ channels }: { channels: Channel[] }) {
  const [selected, select] = useState("");
  const id = channels.some(channel => channel.channel_id === selected) ? selected : channels[0]?.channel_id;
  const [configured, setConfigured] = useState<boolean | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [error, setError] = useState("");
  const [message, setMessage] = useState("");
  const [reloadToken, setReloadToken] = useState(0);
  const requestGate = useRef(new LatestRequestGate());
  const selectedChannel = useRef(id ?? "");
  selectedChannel.current = id ?? "";
  const endpoint = "/api/v1/channels/" + encodeURIComponent(id ?? "") + "/distribution";

  useEffect(() => {
    if (!id) return;
    const controller = new AbortController();
    setConfigured(null);
    setProgress(null);
    setLoadError("");
    setError("");
    setMessage("");
    setUrl("");
    let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      const requestChannel = id;
      const request = requestGate.current.begin(requestChannel);
      try {
        const result = await apiRequest<Progress>(endpoint, { signal: controller.signal });
        if (controller.signal.aborted || !requestGate.current.accepts(request, requestChannel)) return;
        setConfigured(result.rtmp_configured);
        setProgress(result);
        setLoadError("");
      } catch (problem) {
        if (controller.signal.aborted || !requestGate.current.accepts(request, requestChannel)) return;
        setConfigured(null);
        setProgress(null);
        setLoadError(problem instanceof Error ? problem.message : "Streaming destination status could not be read.");
      } finally {
        if (!controller.signal.aborted) timer = setTimeout(() => void refresh(), 5000);
      }
    };
    void refresh();
    return () => {
      requestGate.current.invalidate();
      controller.abort();
      clearTimeout(timer);
    };
  }, [id, endpoint, reloadToken]);

  async function save(enabled: boolean) {
    const requestChannel = id;
    if (!requestChannel || configured === null || busy) return;
    const request = requestGate.current.begin(requestChannel);
    setBusy(true);
    setError("");
    setMessage("");
    try {
      const body = enabled ? { enabled, rtmp_url: url.trim() } : { enabled };
      const result = await apiRequest<Progress>(endpoint, { method: "PUT", body: JSON.stringify(body) });
      if (selectedChannel.current !== requestChannel || !requestGate.current.accepts(request, requestChannel)) return;
      setUrl("");
      setConfigured(result.rtmp_configured);
      setProgress(result);
      setLoadError("");
      setMessage(enabled ? "Streaming destination saved." : "Streaming output turned off.");
    } catch (problem) {
      if (selectedChannel.current === requestChannel) {
        setError(problem instanceof Error ? problem.message : "Could not update the publisher.");
      }
    } finally {
      setBusy(false);
    }
  }

  if (!id) return null;
  const statusText = loadError
    ? "Streaming destination status is unavailable."
    : configured === null
      ? "Reading streaming destination status…"
      : configured
        ? "A streaming destination is configured."
        : "Streaming destination is off.";
  return <section className="panel distribution-panel">
    <div className="panel-head"><div><p className="eyebrow">Distribution</p><h2>Continuous streaming output</h2></div></div>
    <label>Channel<select value={id} disabled={busy} onChange={e => select(e.target.value)}>
      {channels.map(c => <option key={c.channel_id} value={c.channel_id}>{c.display_name}</option>)}
    </select></label>
    <div className={loadError || configured === null ? "headend-warning" : "notice"} role="status">{statusText}</div>
    {loadError && <div className="error-box distribution-error" role="alert"><span>{loadError}</span><button type="button" className="secondary" disabled={busy} onClick={() => setReloadToken((value) => value + 1)}>Retry status</button></div>}
    {progress && <dl><dt>Streaming output</dt><dd>{configured ? observed(progress.rtmp_last_progress_unix) : "Off"}</dd><dt>Portal feed</dt><dd>{observed(progress.portal_last_progress_unix)}</dd></dl>}
    <form onSubmit={(e: FormEvent) => { e.preventDefault(); void save(true); }}>
      <label>RTMP or RTMPS URL including the stream key<input type="password" autoComplete="off" spellCheck={false} value={url}
        onChange={e => { setUrl(e.target.value); setMessage(""); }} required disabled={busy || configured === null} /></label>
      <div className="button-row distribution-actions">
        <button className="primary" disabled={busy || configured === null || !url.trim()}>Save destination</button>
        {configured && <button type="button" className="secondary" disabled={busy || configured === null} onClick={() => void save(false)}>Turn off streaming</button>}
      </div>
    </form>
    {error && <div className="error-box" role="alert">{error}</div>}
    {message && <div className="notice" role="status">{message}</div>}
  </section>;
}
