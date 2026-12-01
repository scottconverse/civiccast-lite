import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { apiRequest, ApiError } from "./api-client";

type Visibility = "private" | "unlisted" | "public";
type AudienceChoice = "" | "yes" | "no";
type JobState = "pending" | "uploading" | "processing" | "ready" | "failed" | "needs_review";
type Job = { job_id: string; state: JobState; uploaded_bytes: number; total_bytes: number; visibility: Visibility; watch_url: string | null; failure: string | null };
type Connection = { channel_id: string; channel_title: string };
type Props = { assetId: string; assetTitle: string; assetReady: boolean; canUpload: boolean };

const ACTIVE_STATES: JobState[] = ["pending", "uploading", "processing"];
const STATE_LABEL: Record<JobState, string> = { pending: "Queued", uploading: "Uploading", processing: "Processing on YouTube", ready: "Ready", failed: "Failed", needs_review: "Needs review" };
const UNCERTAIN_SUBMIT_MESSAGE = "We could not confirm whether the upload started. To avoid a duplicate upload, do not resubmit. Use “Check upload status” below; if the result is still unclear, ask an operator to review the submission.";

function isActive(state: JobState): boolean {
  return ACTIVE_STATES.includes(state);
}

function stateDescription(state: JobState): string {
  switch (state) {
    case "pending":
      return "Queued. The upload has not started yet.";
    case "uploading":
      return "The file is being uploaded to YouTube.";
    case "processing":
      return "YouTube is processing the video. This can take a few minutes.";
    case "ready":
      return "The video is ready on YouTube.";
    case "failed":
      return "The upload failed. Ask a Setup Admin to review the recording and its upload status.";
    case "needs_review":
      return "This upload needs operator review. Do not resubmit until an operator confirms the next step.";
  }
}

function privacyExplanation(visibility: Visibility): string {
  switch (visibility) {
    case "private":
      return "Only you and people you choose can view it. Sharing a private link does not make it public; viewers must sign in to a permitted Google account (restricted viewer sign-in).";
    case "unlisted":
      return "Anyone with the link can view it, but it will not appear in search results or on your channel.";
    case "public":
      return "Anyone can view it, and it can appear in search results and on your channel.";
  }
}

function uploadProgress(job: Job): number | null {
  if (job.total_bytes <= 0) return null;
  return Math.min(100, Math.round((job.uploaded_bytes / job.total_bytes) * 100));
}

function cleanWatchUrl(raw: string): string | null {
  try {
    const url = new URL(raw);
    if (url.protocol !== "https:") return null;
    if (url.username || url.password || url.port) return null;
    if (url.hostname !== "youtube.com" && url.hostname !== "www.youtube.com") return null;
    if (url.pathname !== "/watch") return null;
    const videoId = url.searchParams.get("v");
    if (!videoId || !/^[A-Za-z0-9_-]{11}$/.test(videoId)) return null;
    return `https://www.youtube.com/watch?v=${videoId}`;
  } catch {
    return null;
  }
}

export function YouTubeUpload(props: Props) {
  return <YouTubeUploadInner key={props.assetId} {...props} />;
}

function YouTubeUploadInner({ assetId, assetTitle, assetReady, canUpload }: Props) {
  const baseId = useId();
  const headingId = `${baseId}-heading`;
  const titleId = `${baseId}-title`;
  const descriptionId = `${baseId}-description`;
  const visibilityId = `${baseId}-visibility`;
  const publicConfirmId = `${baseId}-public-confirm`;
  const audienceId = `${baseId}-audience`;
  const audienceNoteId = `${baseId}-audience-note`;

  const [connection, setConnection] = useState<Connection | null>(null);
  const [job, setJob] = useState<Job | null>(null);
  const [loading, setLoading] = useState(true);
  const [initError, setInitError] = useState<string | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [title, setTitle] = useState(() => assetTitle.slice(0, 100));
  const [description, setDescription] = useState("");
  const [visibility, setVisibility] = useState<Visibility>("private");
  const [publicConfirmed, setPublicConfirmed] = useState(false);
  const [madeForKids, setMadeForKids] = useState<AudienceChoice>("");
  const [submitting, setSubmitting] = useState(false);
  const [checkingStatus, setCheckingStatus] = useState(false);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [postLocked, setPostLocked] = useState(false);
  const [copyNotice, setCopyNotice] = useState<string | null>(null);
  const submitLock = useRef(false);
  const postController = useRef<AbortController | null>(null);
  const checkController = useRef<AbortController | null>(null);

  useEffect(() => () => {
    postController.current?.abort();
    checkController.current?.abort();
  }, []);

  useEffect(() => {
    if (!canUpload) { setLoading(false); return; }
    const controller = new AbortController();
    let live = true;
    setLoading(true);
    setInitError(null);
    setStatusError(null);
    (async () => {
      try {
        const [nextConnection, nextJob] = await Promise.all([
          apiRequest<Connection | null>("/api/v1/youtube-uploads/connection", { signal: controller.signal }),
          apiRequest<Job | null>(`/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}`, { signal: controller.signal }),
        ]);
        if (!live) return;
        setConnection(nextConnection);
        setJob(nextJob);
      } catch (error) {
        if (!live || (error instanceof DOMException && error.name === "AbortError")) return;
        setInitError("Could not load YouTube upload information.");
      } finally {
        if (live) setLoading(false);
      }
    })();
    return () => { live = false; controller.abort(); };
  }, [canUpload, assetId, reloadToken]);

  useEffect(() => {
    if (!canUpload || !job || !isActive(job.state)) return;
    const controller = new AbortController();
    const jobId = job.job_id;
    let live = true;
    let timer: number | undefined;
    const tick = async () => {
      try {
        const nextJob = await apiRequest<Job>(`/api/v1/youtube-uploads/jobs/${encodeURIComponent(jobId)}`, { signal: controller.signal });
        if (!live) return;
        setJob(nextJob);
        setStatusError(null);
        if (isActive(nextJob.state)) timer = window.setTimeout(tick, 3000);
      } catch (error) {
        if (!live || (error instanceof DOMException && error.name === "AbortError")) return;
        setStatusError("Could not refresh the upload status. Retrying shortly.");
        timer = window.setTimeout(tick, 3000);
      }
    };
    timer = window.setTimeout(tick, 3000);
    return () => { live = false; controller.abort(); if (timer !== undefined) window.clearTimeout(timer); };
  }, [canUpload, job?.job_id, job?.state]);

  const lockedByJob = job !== null;
  const titleReady = title.trim().length > 0;
  const audienceSelected = madeForKids === "yes" || madeForKids === "no";
  const publicNeedsConfirmation = visibility === "public" && !publicConfirmed;
  const canSubmit = canUpload && assetReady && connection !== null && audienceSelected && titleReady && !loading && !initError && !submitting && !postLocked && !lockedByJob;

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!canSubmit || submitLock.current || !connection) return;
    if (!audienceSelected) { setSubmitError("Select whether the recording is made for kids."); return; }
    if (!titleReady) { setSubmitError("Enter a title before submitting."); return; }
    if (publicNeedsConfirmation) { setSubmitError("Confirm that the video will be public before submitting."); return; }
    submitLock.current = true;
    setSubmitting(true);
    setSubmitError(null);
    const controller = new AbortController();
    postController.current = controller;
    try {
      const created = await apiRequest<Job>("/api/v1/youtube-uploads/jobs", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ asset_id: assetId, title: title.trim(), description, visibility, made_for_kids: madeForKids === "yes", expected_channel_id: connection.channel_id }),
        signal: controller.signal,
      });
      if (controller.signal.aborted) return;
      setJob(created);
      setCopyNotice(null);
    } catch (error) {
      if (controller.signal.aborted) return;
      if (error instanceof ApiError && (error.status === 400 || error.status === 403 || error.status === 422)) {
        setSubmitError("The submission was rejected. Review the form and try again.");
      } else {
        setPostLocked(true);
        setSubmitError(UNCERTAIN_SUBMIT_MESSAGE);
      }
    } finally {
      submitLock.current = false;
      if (!controller.signal.aborted) setSubmitting(false);
    }
  };

  const handleCheckStatus = async () => {
    if (checkingStatus) return;
    setCheckingStatus(true);
    setStatusError(null);
    const controller = new AbortController();
    checkController.current = controller;
    try {
      const nextJob = await apiRequest<Job | null>(`/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}`, { signal: controller.signal });
      if (controller.signal.aborted) return;
      setJob(nextJob);
    } catch (error) {
      if (controller.signal.aborted) return;
      setStatusError("Could not check upload status. Try again, or ask an operator to review the submission.");
    } finally {
      if (!controller.signal.aborted) setCheckingStatus(false);
      if (checkController.current === controller) checkController.current = null;
    }
  };

  const handleCopy = async (url: string) => {
    try {
      await navigator.clipboard.writeText(url);
      setCopyNotice("Watch link copied.");
    } catch {
      setCopyNotice("Could not copy the link. Select it and copy it manually.");
    }
  };

  if (!canUpload) return <section aria-label="YouTube upload"><p>YouTube uploading is unavailable for this asset.</p></section>;
  if (loading) return <section aria-busy="true" aria-label="YouTube upload"><p>Loading YouTube upload details…</p></section>;
  if (initError) {
    return (
      <section aria-label="YouTube upload">
        <p role="alert">{initError}</p>
        <button type="button" onClick={() => setReloadToken((value) => value + 1)}>Reload</button>
      </section>
    );
  }

  const progress = job ? uploadProgress(job) : null;
  const watchUrl = job?.watch_url ? cleanWatchUrl(job.watch_url) : null;

  return (
    <section aria-label="YouTube upload">
      {job && (
        <div role="status" aria-live="polite">
          <h3>Current upload</h3>
          <p>Status: {STATE_LABEL[job.state]}</p>
          <p>{job.failure === "youtube_upload_reconnect_required" ? "Ask a Setup Admin to reconnect the same YouTube channel. The upload will resume automatically." : stateDescription(job.state)}</p>
          <p>Privacy: {job.visibility}</p>
          {job.state === "uploading" && progress !== null && (
            <>
              <progress value={progress} max={100} aria-label={`Upload progress: ${progress}%`} />
              <p>{progress}% ({job.uploaded_bytes} of {job.total_bytes} bytes)</p>
            </>
          )}
          {job.state === "uploading" && progress === null && (
            <>
              <progress aria-label="Upload progress: size unknown" />
              <p>Upload size is unknown, so an exact percentage is not available. Uploaded {job.uploaded_bytes} bytes so far.</p>
            </>
          )}
          {job.state === "ready" && watchUrl && (
            <p>
              <a href={watchUrl} target="_blank" rel="noreferrer">Open watch page</a>{" "}
              <button type="button" onClick={() => void handleCopy(watchUrl)}>Copy watch link</button>
            </p>
          )}
          {job.state === "ready" && !watchUrl && <p>The video is ready, but its watch link is unavailable.</p>}
          {copyNotice && <p role="status">{copyNotice}</p>}
        </div>
      )}
      {statusError && <p role="alert">{statusError}</p>}

      {connection === null ? (
        <div>
          <p role="status">No YouTube channel is connected.</p>
          <p>Ask a station admin to connect a channel in Setup Admin before uploading.</p>
          <button type="button" onClick={() => setReloadToken((value) => value + 1)}>Check again</button>
        </div>
      ) : (
        <form onSubmit={handleSubmit} aria-labelledby={headingId}>
          <h3 id={headingId}>Upload to YouTube</h3>
          <p>Verified destination: <strong>{connection.channel_title}</strong></p>
          <p>Channel ID: <code>{connection.channel_id}</code></p>
          {!assetReady && <p>The asset is still being prepared. Uploading will unlock when it is ready.</p>}
          {lockedByJob && job && <p>Posting is locked while an existing upload is {STATE_LABEL[job.state].toLowerCase()}.</p>}
          <label htmlFor={titleId}>Title</label>
          <input id={titleId} value={title} onChange={(event) => setTitle(event.target.value)} maxLength={100} required disabled={submitting} />
          <p>{title.length}/100 characters</p>
          <label htmlFor={descriptionId}>Description (optional)</label>
          <textarea id={descriptionId} value={description} onChange={(event) => setDescription(event.target.value)} maxLength={5000} disabled={submitting} />
          <p>{description.length}/5000 characters</p>
          <label htmlFor={visibilityId}>Privacy</label>
          <select
            id={visibilityId}
            value={visibility}
            onChange={(event) => {
              setVisibility(event.target.value as Visibility);
              setPublicConfirmed(false);
            }}
            disabled={submitting}
          >
            <option value="private">Private</option>
            <option value="unlisted">Unlisted</option>
            <option value="public">Public</option>
          </select>
          <p>{privacyExplanation(visibility)}</p>
          {visibility === "public" && (
            <label htmlFor={publicConfirmId}>
              <input id={publicConfirmId} type="checkbox" checked={publicConfirmed} onChange={(event) => setPublicConfirmed(event.target.checked)} disabled={submitting} />
              I confirm this video will be publicly visible.
            </label>
          )}
          <label htmlFor={audienceId}>Audience (required)</label>
          <select
            id={audienceId}
            value={madeForKids}
            onChange={(event) => setMadeForKids(event.target.value as AudienceChoice)}
            required
            disabled={submitting}
            aria-describedby={audienceNoteId}
          >
            <option value="" disabled>Select an audience</option>
            <option value="yes">Yes</option>
            <option value="no">No</option>
          </select>
          <p id={audienceNoteId}>Choose Yes if the recording is directed to children.</p>
          {postLocked && (
            <div role="alert">
              <p>{submitError ?? UNCERTAIN_SUBMIT_MESSAGE}</p>
              <button type="button" onClick={() => void handleCheckStatus()} disabled={checkingStatus}>
                {checkingStatus ? "Checking upload status…" : "Check upload status"}
              </button>
            </div>
          )}
          {!postLocked && submitError && <p role="alert">{submitError}</p>}
          <button type="submit" disabled={!canSubmit || publicNeedsConfirmation}>
            {submitting ? "Submitting…" : "Start upload"}
          </button>
        </form>
      )}
    </section>
  );
}
