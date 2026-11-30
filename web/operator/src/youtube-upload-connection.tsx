import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { apiRequest } from "./api-client";

type Connection = { channel_id: string; channel_title: string } | null;

const CHANNEL_ID_PATTERN = /^UC[A-Za-z0-9_-]{22}$/;

function safeAuthorizationUrl(raw: unknown): string | null {
  if (typeof raw !== "string" || raw.length === 0) return null;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (url.protocol !== "https:") return null;
  if (url.hostname !== "accounts.google.com") return null;
  if (url.port !== "") return null;
  if (url.username !== "" || url.password !== "") return null;
  if (url.pathname !== "/o/oauth2/v2/auth") return null;
  return url.href;
}

export function YouTubeUploadConnection() {
  const [isAdmin, setIsAdmin] = useState<boolean | null>(null);
  const [connection, setConnection] = useState<Connection>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [authorizationUrl, setAuthorizationUrl] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);

  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [expectedChannelId, setExpectedChannelId] = useState("");
  const expectedTouched = useRef(false);

  const loadController = useRef<AbortController | null>(null);
  const startController = useRef<AbortController | null>(null);
  const deleteController = useRef<AbortController | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    (async () => {
      try {
        const data = await apiRequest<{ session: { roles: string[] } }>(
          "/api/v1/auth/session",
          { signal: controller.signal },
        );
        if (controller.signal.aborted) return;
        const roles = data?.session?.roles;
        setIsAdmin(Array.isArray(roles) && roles.includes("setup_admin"));
      } catch {
        if (controller.signal.aborted) return;
        setIsAdmin(false);
      }
    })();
    return () => controller.abort();
  }, []);

  useEffect(() => {
    return () => {
      loadController.current?.abort();
      startController.current?.abort();
      deleteController.current?.abort();
    };
  }, []);

  const loadConnection = useCallback(async () => {
    loadController.current?.abort();
    const controller = new AbortController();
    loadController.current = controller;
    setLoading(true);
    setError(null);
    setNotice(null);
    try {
      const data = await apiRequest<Connection>(
        "/api/v1/youtube-uploads/connection",
        { signal: controller.signal },
      );
      if (controller.signal.aborted) return;
      const next = data ?? null;
      setConnection(next);
      if (!expectedTouched.current) {
        setExpectedChannelId(next ? next.channel_id : "");
      }
    } catch {
      if (controller.signal.aborted) return;
      setError("Could not load the YouTube upload connection.");
    } finally {
      if (!controller.signal.aborted) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (isAdmin !== true) return;
    void loadConnection();
  }, [isAdmin, loadConnection]);

  async function handleStart(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (loading) return;

    const id = clientId.trim();
    const secret = clientSecret;
    const channelId = expectedChannelId.trim();

    setError(null);
    setNotice(null);
    setAuthorizationUrl(null);

    if (id.length === 0 || secret.length === 0) {
      setError("Enter the OAuth client ID and client secret.");
      return;
    }
    if (!CHANNEL_ID_PATTERN.test(channelId)) {
      setError("Expected YouTube channel ID must be UC followed by 22 letters, digits, hyphens or underscores.");
      return;
    }

    startController.current?.abort();
    const controller = new AbortController();
    startController.current = controller;
    setLoading(true);
    setClientSecret("");
    try {
      const data = await apiRequest<{ authorization_url: string }>(
        "/api/v1/youtube-uploads/connection/start",
        {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            client_id: id,
            client_secret: secret,
            expected_channel_id: channelId,
          }),
          signal: controller.signal,
        },
      );
      if (controller.signal.aborted) return;
      const url = safeAuthorizationUrl(data?.authorization_url);
      if (!url) {
        setError("Could not start the YouTube authorization.");
        return;
      }
      setAuthorizationUrl(url);
      setNotice(
        "Open the authorization link on this station: the OAuth callback is loopback, and the request stays valid for 5 minutes.",
      );
    } catch {
      if (controller.signal.aborted) return;
      setError("Could not start the YouTube authorization.");
    } finally {
      if (!controller.signal.aborted) {
        setClientSecret("");
        setLoading(false);
      }
    }
  }

  async function handleDisconnect() {
    if (loading) return;

    deleteController.current?.abort();
    const controller = new AbortController();
    deleteController.current = controller;
    setLoading(true);
    setError(null);
    setNotice(null);
    setAuthorizationUrl(null);
    try {
      await apiRequest<null>("/api/v1/youtube-uploads/connection", {
        method: "DELETE",
        signal: controller.signal,
      });
      if (controller.signal.aborted) return;
      setConnection(null);
      setConfirming(false);
      if (!expectedTouched.current) setExpectedChannelId("");
      setNotice("The YouTube upload connection was removed.");
    } catch {
      if (controller.signal.aborted) return;
      setError("Could not disconnect the YouTube upload connection.");
    } finally {
      if (!controller.signal.aborted) setLoading(false);
    }
  }

  if (isAdmin !== true) return null;

  return (
    <article className="panel">
      <h2>YouTube upload connection</h2>

      {connection ? (
        <p>
          Connected channel: <strong>{connection.channel_title}</strong>{" "}
          <span className="muted">({connection.channel_id})</span>
        </p>
      ) : (
        <p className="muted">No YouTube channel is connected.</p>
      )}

      <p className="muted">
        Create a Google OAuth <strong>Desktop app</strong> client with the YouTube Data
        API enabled. Open the authorization link on this station itself: the OAuth
        callback uses loopback, and the request is valid for 5 minutes.
      </p>

      <form onSubmit={handleStart} noValidate>
        <label>
          OAuth client ID
          <input
            type="text"
            value={clientId}
            onChange={(event) => setClientId(event.target.value)}
            autoComplete="off"
            spellCheck={false}
            disabled={loading}
          />
        </label>

        <label>
          OAuth client secret
          <input
            type="password"
            value={clientSecret}
            onChange={(event) => setClientSecret(event.target.value)}
            autoComplete="new-password"
            spellCheck={false}
            disabled={loading}
          />
        </label>

        <label>
          Expected YouTube channel ID
          <input
            type="text"
            value={expectedChannelId}
            onChange={(event) => {
              expectedTouched.current = true;
              setExpectedChannelId(event.target.value);
            }}
            autoComplete="off"
            spellCheck={false}
            aria-describedby="youtube-expected-hint"
            disabled={loading}
          />
        </label>
        <p id="youtube-expected-hint" className="muted">
          Prevents authorizing the wrong channel.
        </p>

        <div className="button-row">
          <button className="primary" type="submit" disabled={loading}>
            Start authorization
          </button>
          <button
            className="secondary"
            type="button"
            onClick={() => void loadConnection()}
            disabled={loading}
          >
            Refresh connection
          </button>
        </div>
      </form>

      {authorizationUrl && (
        <div className="button-row">
          <a
            className="primary"
            href={authorizationUrl}
            target="_blank"
            rel="noopener noreferrer"
          >
            Authorize with Google
          </a>
        </div>
      )}

      {connection && (
        <div className="button-row">
          {confirming ? (
            <>
              <button
                className="secondary"
                type="button"
                onClick={() => void handleDisconnect()}
                disabled={loading}
              >
                Confirm disconnect
              </button>
              <button
                className="secondary"
                type="button"
                onClick={() => setConfirming(false)}
                disabled={loading}
              >
                Cancel
              </button>
            </>
          ) : (
            <button
              className="secondary"
              type="button"
              onClick={() => setConfirming(true)}
              disabled={loading}
            >
              Disconnect
            </button>
          )}
        </div>
      )}

      {error && (
        <p className="error-box" role="alert">
          {error}
        </p>
      )}
      {notice && !error && (
        <p className="muted" aria-live="polite">
          {notice}
        </p>
      )}
    </article>
  );
}
