import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { LatestRequestGate, apiRequest, ApiError } from "./api-client";

type Visibility = "private" | "unlisted" | "public";
type AudienceChoice = "" | "yes" | "no";
type JobState = "pending" | "uploading" | "processing" | "ready" | "failed" | "needs_review";
type Job = {
  job_id: string;
  state: JobState;
  uploaded_bytes: number;
  total_bytes: number;
  visibility: Visibility;
  watch_url: string | null;
  failure: string | null;
  channel_id?: string;
  channel_title?: string | null;
};
type Connection = { channel_id: string; channel_title: string };
type Props = { assetId: string; assetTitle: string; assetReady: boolean; canUpload: boolean };

const ACTIVE_STATES: JobState[] = ["pending", "uploading", "processing"];
const STATE_LABEL: Record<JobState, string> = { pending: "Queued", uploading: "Uploading", processing: "Processing on YouTube", ready: "Ready", failed: "Failed", needs_review: "Needs review" };
const UNCERTAIN_SUBMIT_MESSAGE = "We could not confirm whether the upload started. To avoid a duplicate upload, do not resubmit. Use “Check upload status” below; if the result is still unclear, ask an operator to review the submission.";
const CONNECTION_CHANGED_MESSAGE = "The YouTube connection changed before this upload started. Review the verified destination and confirm again.";
const NOT_CONNECTED_MESSAGE = "No YouTube channel is connected. Connect a channel in Setup Admin, then review and confirm the destination before uploading.";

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

function jobMatchesConnection(job: Job, connection: Connection): boolean {
  return job.channel_id === connection.channel_id;
}

function definiteConnectionRejection(error: unknown): "connection_changed" | "youtube_not_connected" | null {
  if (!(error instanceof ApiError) || error.status !== 409) return null;
  if (error.code === "connection_changed" || error.code === "youtube_not_connected") return error.code;
  return null;
}

function knownVideoId(job: Job): string | null {
  const watchUrl = job.watch_url ? cleanWatchUrl(job.watch_url) : null;
  return watchUrl ? new URL(watchUrl).searchParams.get("v") : null;
}

function recheckErrorMessage(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.status === 409 && error.code === "connection_changed") {
      return "The connected YouTube destination changed. Confirm the current destination and try again.";
    }
    if (error.status === 409 && error.code === "youtube_not_connected") {
      return "No YouTube channel is connected. Check the connection and try again.";
    }
    if (error.status === 409 && error.code === "processing_recheck_unavailable") {
      return "This upload cannot be checked again until it has a known video for the connected destination.";
    }
    if (error.status === 404) {
      return "This upload job no longer exists. Reload the asset to see the current status.";
    }
  }
  return "Could not check processing status again. The existing upload was not changed. Try again.";
}

function UploadJobStatus({
  job,
  kind,
  destinationLabel,
  destinationId,
  onCopy,
  onRecheck,
  rechecking = false,
  recheckError = null,
}: {
  job: Job;
  kind: "previous" | "current";
  destinationLabel: string;
  destinationId: string;
  onCopy: (url: string) => void;
  onRecheck?: () => void;
  rechecking?: boolean;
  recheckError?: string | null;
}) {
  const progress = uploadProgress(job);
  const watchUrl = job.watch_url ? cleanWatchUrl(job.watch_url) : null;
  const showKnownVideo = job.state === "ready" || job.state === "needs_review";
  return (
    <div role="status" aria-live="polite" aria-label={kind === "previous" ? "Previous upload" : "Current destination upload"}>
      <h3>{kind === "previous" ? "Previous upload" : "Current destination upload"}</h3>
      <p>{kind === "previous" ? "Original destination" : "Destination"}: <strong>{destinationLabel}</strong></p>
      <p>{kind === "previous" ? "Original channel ID" : "Channel ID"}: <code>{destinationId}</code></p>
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
      {showKnownVideo && watchUrl && (
        <p>
          <a href={watchUrl} target="_blank" rel="noreferrer">{job.state === "ready" ? "Open watch page" : "Open known video page"}</a>{" "}
          <button type="button" onClick={() => onCopy(watchUrl)}>Copy watch link</button>
        </p>
      )}
      {job.state === "ready" && !watchUrl && <p>The video is ready, but its watch link is unavailable.</p>}
      {kind === "current" && job.state === "needs_review" && watchUrl && job.channel_id === destinationId && onRecheck && (
        <div>
          <button type="button" onClick={onRecheck} disabled={rechecking}>
            {rechecking ? "Checking processing…" : "Check processing again"}
          </button>
          {recheckError && <p role="alert">{recheckError}</p>}
        </div>
      )}
    </div>
  );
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
  const [currentJob, setCurrentJob] = useState<Job | null>(null);
  const [previousJob, setPreviousJob] = useState<Job | null>(null);
  const [loading, setLoading] = useState(true);
  const [initError, setInitError] = useState<string | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [connectionNotice, setConnectionNotice] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [title, setTitle] = useState(() => assetTitle.slice(0, 100));
  const [description, setDescription] = useState("");
  const [visibility, setVisibility] = useState<Visibility>("private");
  const [publicConfirmed, setPublicConfirmed] = useState(false);
  const [madeForKids, setMadeForKids] = useState<AudienceChoice>("");
  const [submitting, setSubmitting] = useState(false);
  const [checkingStatus, setCheckingStatus] = useState(false);
  const [recheckingJobId, setRecheckingJobId] = useState<string | null>(null);
  const [recheckError, setRecheckError] = useState<string | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [postLocked, setPostLocked] = useState(false);
  const [copyNotice, setCopyNotice] = useState<string | null>(null);
  const submitLock = useRef(false);
  const postController = useRef<AbortController | null>(null);
  const checkController = useRef<AbortController | null>(null);
  const recheckController = useRef<AbortController | null>(null);
  const recheckGate = useRef(new LatestRequestGate());
  const recheckIdentity = useRef<string | null>(null);
  const recheckIdentityKey = connection && currentJob
    ? `${connection.channel_id}:${currentJob.channel_id ?? ""}:${currentJob.job_id}`
    : null;
  recheckIdentity.current = recheckIdentityKey;

  useEffect(() => () => {
    postController.current?.abort();
    checkController.current?.abort();
    recheckController.current?.abort();
  }, []);

  useEffect(() => {
    recheckGate.current.invalidate();
    recheckController.current?.abort();
    recheckController.current = null;
    setRecheckingJobId(null);
    setRecheckError(null);
  }, [assetId, connection?.channel_id, currentJob?.job_id, currentJob?.channel_id]);

  useEffect(() => {
    if (!canUpload) { setLoading(false); return; }
    const controller = new AbortController();
    let live = true;
    setLoading(true);
    setInitError(null);
    setStatusError(null);
    (async () => {
      try {
        const [nextConnection, latestJob] = await Promise.all([
          apiRequest<Connection | null>("/api/v1/youtube-uploads/connection", { signal: controller.signal }),
          apiRequest<Job | null>(`/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}`, { signal: controller.signal }),
        ]);
        if (!live) return;

        let nextCurrentJob: Job | null = null;
        let nextPreviousJob: Job | null = null;
        if (nextConnection === null) {
          nextPreviousJob = latestJob;
        } else if (latestJob === null) {
          nextCurrentJob = null;
          nextPreviousJob = null;
        } else if (jobMatchesConnection(latestJob, nextConnection)) {
          nextCurrentJob = latestJob;
          // The asset-only endpoint is retained for compatibility and returns
          // the latest job. Separate the prior channel's job from the current
          // destination so history can never be mislabeled as the current job.
          const priorJob = await apiRequest<Job | null>(
            `/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}&exclude_channel_id=${encodeURIComponent(nextConnection.channel_id)}`,
            { signal: controller.signal },
          );
          if (!live) return;
          if (priorJob && !jobMatchesConnection(priorJob, nextConnection)) {
            nextPreviousJob = priorJob;
          }
        } else {
          nextPreviousJob = latestJob;
          // Query the current destination separately. If an older server or
          // fixture ignores the filter, never relabel its response as current.
          const destinationJob = await apiRequest<Job | null>(
            `/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}&channel_id=${encodeURIComponent(nextConnection.channel_id)}`,
            { signal: controller.signal },
          );
          if (!live) return;
          if (destinationJob && jobMatchesConnection(destinationJob, nextConnection)) {
            nextCurrentJob = destinationJob;
          } else if (!nextPreviousJob && destinationJob) {
            nextPreviousJob = destinationJob;
          }
        }

        setConnection(nextConnection);
        setCurrentJob(nextCurrentJob);
        setPreviousJob(nextPreviousJob);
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
    if (!canUpload) return;
    const watched = Array.from(new Set(
      [currentJob, previousJob]
        .filter((job): job is Job => job !== null && isActive(job.state))
        .map((job) => job.job_id),
    ));
    if (watched.length === 0) return;
    const controller = new AbortController();
    let live = true;
    let timer: number | undefined;
    const tick = async () => {
      try {
        const nextJobs = await Promise.all(
          watched.map((jobId) => apiRequest<Job>(`/api/v1/youtube-uploads/jobs/${encodeURIComponent(jobId)}`, { signal: controller.signal })),
        );
        if (!live) return;
        const byId = new Map(nextJobs.map((job) => [job.job_id, job]));
        setCurrentJob((current) => (current && byId.get(current.job_id)) || current);
        setPreviousJob((previous) => (previous && byId.get(previous.job_id)) || previous);
        setStatusError(null);
        if (nextJobs.some((job) => isActive(job.state))) timer = window.setTimeout(tick, 3000);
      } catch (error) {
        if (!live || (error instanceof DOMException && error.name === "AbortError")) return;
        setStatusError("Could not refresh the upload status. Retrying shortly.");
        timer = window.setTimeout(tick, 3000);
      }
    };
    timer = window.setTimeout(tick, 3000);
    return () => { live = false; controller.abort(); if (timer !== undefined) window.clearTimeout(timer); };
  }, [canUpload, currentJob?.job_id, currentJob?.state, previousJob?.job_id, previousJob?.state]);

  const lockedByJob = currentJob !== null;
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
    setCopyNotice(null);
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
      setCurrentJob({
        ...created,
        channel_id: created.channel_id || connection.channel_id,
        channel_title: created.channel_title ?? connection.channel_title,
      });
      setConnectionNotice(null);
      setPostLocked(false);
    } catch (error) {
      if (controller.signal.aborted) return;
      const definiteRejection = definiteConnectionRejection(error);
      if (definiteRejection) {
        // These two 409 codes are emitted before job insertion. Clear the
        // protective lock, reload authoritative state, and require the operator
        // to review the destination and submit again. No automatic retry.
        setPostLocked(false);
        setSubmitError(null);
        setCopyNotice(null);
        setPublicConfirmed(false);
        setCurrentJob(null);
        setPreviousJob(null);
        setConnectionNotice(definiteRejection === "connection_changed" ? CONNECTION_CHANGED_MESSAGE : NOT_CONNECTED_MESSAGE);
        setLoading(true);
        setReloadToken((value) => value + 1);
      } else if (error instanceof ApiError && (error.status === 400 || error.status === 403 || error.status === 422)) {
        setSubmitError("The submission was rejected. Review the form and try again.");
      } else {
        // A lost response or ambiguous transport failure may still have
        // inserted a job. Keep the submission locked until an operator resolves it.
        setPostLocked(true);
        setSubmitError(UNCERTAIN_SUBMIT_MESSAGE);
      }
    } finally {
      submitLock.current = false;
      if (!controller.signal.aborted) setSubmitting(false);
    }
  };

  const handleRecheck = async () => {
    if (!connection || !currentJob || recheckingJobId !== null) return;
    const jobId = currentJob.job_id;
    const channelId = connection.channel_id;
    if (
      currentJob.channel_id !== channelId ||
      currentJob.state !== "needs_review" ||
      !knownVideoId(currentJob)
    ) return;
    const key = `${channelId}:${channelId}:${jobId}`;
    const controller = new AbortController();
    const request = recheckGate.current.begin(key);
    recheckController.current = controller;
    setRecheckingJobId(jobId);
    setRecheckError(null);
    try {
      const checked = await apiRequest<Job>(
        `/api/v1/youtube-uploads/jobs/${encodeURIComponent(jobId)}/recheck`,
        { method: "POST", signal: controller.signal },
      );
      if (
        controller.signal.aborted ||
        !recheckGate.current.accepts(request, key) ||
        recheckIdentity.current !== key
      ) return;
      if (
        checked.job_id !== jobId ||
        (checked.channel_id && checked.channel_id !== channelId)
      ) {
        setRecheckError("The upload status response did not match this destination. Try again.");
        return;
      }
      setCurrentJob((latest) => {
        if (!latest || latest.job_id !== jobId || latest.channel_id !== channelId) return latest;
        return {
          ...latest,
          ...checked,
          channel_id: checked.channel_id || latest.channel_id,
          channel_title: checked.channel_title ?? latest.channel_title,
        };
      });
    } catch (error) {
      if (
        controller.signal.aborted ||
        (error instanceof DOMException && error.name === "AbortError") ||
        !recheckGate.current.accepts(request, key) ||
        recheckIdentity.current !== key
      ) return;
      setRecheckError(recheckErrorMessage(error));
    } finally {
      if (recheckController.current === controller) recheckController.current = null;
      if (recheckGate.current.accepts(request, key) && recheckIdentity.current === key) {
        setRecheckingJobId((active) => (active === jobId ? null : active));
      }
    }
  };

  const handleCheckStatus = async () => {
    if (checkingStatus) return;
    setCheckingStatus(true);
    setStatusError(null);
    const controller = new AbortController();
    checkController.current = controller;
    try {
      const latestJob = await apiRequest<Job | null>(
        `/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}`,
        { signal: controller.signal },
      );
      if (controller.signal.aborted) return;
      let nextCurrentJob: Job | null = null;
      let nextPreviousJob: Job | null = null;
      if (connection === null) {
        nextPreviousJob = latestJob;
      } else if (latestJob && jobMatchesConnection(latestJob, connection)) {
        nextCurrentJob = latestJob;
        const priorJob = await apiRequest<Job | null>(
          `/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}&exclude_channel_id=${encodeURIComponent(connection.channel_id)}`,
          { signal: controller.signal },
        );
        if (controller.signal.aborted) return;
        if (priorJob && !jobMatchesConnection(priorJob, connection)) nextPreviousJob = priorJob;
      } else if (latestJob) {
        nextPreviousJob = latestJob;
        const destinationJob = await apiRequest<Job | null>(
          `/api/v1/youtube-uploads/jobs?asset_id=${encodeURIComponent(assetId)}&channel_id=${encodeURIComponent(connection.channel_id)}`,
          { signal: controller.signal },
        );
        if (controller.signal.aborted) return;
        if (destinationJob && jobMatchesConnection(destinationJob, connection)) nextCurrentJob = destinationJob;
        else if (!nextPreviousJob && destinationJob) nextPreviousJob = destinationJob;
      }
      setCurrentJob(nextCurrentJob);
      setPreviousJob(nextPreviousJob);
      // Deliberately do not clear postLocked here. A status check that finds
      // nothing does not prove an ambiguous POST was rejected.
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
        {connectionNotice && <p role="status">{connectionNotice}</p>}
        <p role="alert">{initError}</p>
        <button type="button" onClick={() => setReloadToken((value) => value + 1)}>Reload</button>
      </section>
    );
  }

  const previousChannelLabel = previousJob?.channel_title || previousJob?.channel_id || "Channel not recorded";
  const previousChannelId = previousJob?.channel_id || "Not recorded";
  const currentChannelLabel = currentJob?.channel_title || connection?.channel_title || currentJob?.channel_id || connection?.channel_id || "YouTube channel";
  const currentChannelId = currentJob?.channel_id || connection?.channel_id || "Not recorded";

  return (
    <section aria-label="YouTube upload">
      {connectionNotice && <p role="status">{connectionNotice}</p>}
      {previousJob && (
        <UploadJobStatus
          job={previousJob}
          kind="previous"
          destinationLabel={previousChannelLabel}
          destinationId={previousChannelId}
          onCopy={(url) => void handleCopy(url)}
        />
      )}
      {currentJob && connection && (
        <UploadJobStatus
          job={currentJob}
          kind="current"
          destinationLabel={currentChannelLabel}
          destinationId={currentChannelId}
          onCopy={(url) => void handleCopy(url)}
          onRecheck={() => void handleRecheck()}
          rechecking={recheckingJobId === currentJob.job_id}
          recheckError={recheckError}
        />
      )}
      {copyNotice && <p role="status">{copyNotice}</p>}
      {statusError && <p role="alert">{statusError}</p>}
      {previousJob && connection && (
        <div role="note">
          <p>
            <strong>Previous upload warning:</strong> This recording was already sent to <strong>{previousChannelLabel}</strong>. Starting a new upload will send a separate copy to <strong>{connection.channel_title}</strong>.
          </p>
          {isActive(previousJob.state) && <p>The previous upload is still {STATE_LABEL[previousJob.state].toLowerCase()}.</p>}
        </div>
      )}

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
          {lockedByJob && currentJob && <p>Posting is locked because an upload to this destination already exists ({STATE_LABEL[currentJob.state].toLowerCase()}).</p>}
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
