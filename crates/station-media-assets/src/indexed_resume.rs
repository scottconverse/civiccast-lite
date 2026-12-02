use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gst::prelude::*;
use gstreamer as gst;

use super::{
    AssetError, MediaMetadata, ensure_non_reparse_ancestry, hash_file, make_element, stop_pipeline,
    validate_media,
};

const REMUX_TIMEOUT: Duration = Duration::from_secs(120);
const DURATION_TOLERANCE_NS: u64 = 250_000_000;

pub fn is_canonical_ts_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map_or(false, |ext| ext.eq_ignore_ascii_case("ts"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedResumeArtifact {
    pub media_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

struct StagedTemp {
    path: PathBuf,
}

impl StagedTemp {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for StagedTemp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct PipelineNullGuard<'a> {
    pipeline: &'a gst::Pipeline,
}

impl Drop for PipelineNullGuard<'_> {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        let _ = self.pipeline.state(gst::ClockTime::from_seconds(5));
    }
}

struct TrackTimeline {
    start: AtomicU64,
    end: AtomicU64,
}

impl TrackTimeline {
    fn attach(pad: &gst::Pad) -> Arc<Self> {
        let timeline = Arc::new(Self {
            start: AtomicU64::new(u64::MAX),
            end: AtomicU64::new(0),
        });
        let observed = timeline.clone();
        pad.add_probe(
            gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST,
            move |_, info| {
                if let Some(buffer) = info.buffer() {
                    observed.observe(buffer);
                }
                if let Some(buffers) = info.buffer_list() {
                    for buffer in buffers.iter() {
                        observed.observe(buffer);
                    }
                }
                gst::PadProbeReturn::Ok
            },
        );
        timeline
    }

    fn observe(&self, buffer: &gst::BufferRef) {
        if let Some(pts) = buffer.pts() {
            let pts = pts.nseconds();
            let duration = buffer.duration().map_or(0, |value| value.nseconds());
            self.start.fetch_min(pts, Ordering::Relaxed);
            self.end
                .fetch_max(pts.saturating_add(duration), Ordering::Relaxed);
        }
    }

    fn bounds(&self) -> Result<(u64, u64), AssetError> {
        let start = self.start.load(Ordering::Relaxed);
        let end = self.end.load(Ordering::Relaxed);
        if end <= start {
            return Err(AssetError::UnsupportedMedia(
                "indexed-resume remux did not observe a valid track timeline".into(),
            ));
        }
        Ok((start, end))
    }
}

pub fn derive_indexed_resume(
    source: impl AsRef<Path>,
    root: impl AsRef<Path>,
    asset_id: &str,
) -> Result<IndexedResumeArtifact, AssetError> {
    let source = source.as_ref();
    let root = root.as_ref();

    if asset_id.len() != 64
        || !asset_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(AssetError::InvalidSource(
            "asset identity must be a lowercase SHA-256 digest".into(),
        ));
    }

    if !is_canonical_ts_path(source) {
        return Err(AssetError::InvalidSource(
            "source must have a .ts extension".into(),
        ));
    }

    ensure_non_reparse_ancestry(source)?;

    let source_meta = fs::symlink_metadata(source)
        .map_err(|error| AssetError::InvalidSource(error.to_string()))?;
    if !source_meta.file_type().is_file() {
        return Err(AssetError::InvalidSource(
            "source must be a regular file".into(),
        ));
    }

    if root.is_dir() {
        ensure_non_reparse_ancestry(root)?;
    } else {
        super::create_non_reparse_directory_chain(root)?;
    }
    let root = fs::canonicalize(root).map_err(|error| AssetError::Io(error.to_string()))?;
    ensure_non_reparse_ancestry(&root)?;

    let (hash_before, size_before) = hash_file(source)?;
    if hash_before != asset_id {
        return Err(AssetError::InvalidSource(format!(
            "source identity mismatch: expected {asset_id}, measured {hash_before}"
        )));
    }

    let source_metadata = validate_media(source)?;
    if source_metadata.video_streams != 1 || source_metadata.audio_streams != 1 {
        return Err(AssetError::UnsupportedMedia(
            "indexed-resume sources must contain exactly one video and one audio stream".into(),
        ));
    }
    if !looks_like_h264(&source_metadata.video_codec) {
        return Err(AssetError::UnsupportedMedia(format!(
            "indexed-resume source video codec must be H.264, got {}",
            source_metadata.video_codec
        )));
    }
    if !looks_like_aac(&source_metadata.audio_codec) {
        return Err(AssetError::UnsupportedMedia(format!(
            "indexed-resume source audio codec must be AAC, got {}",
            source_metadata.audio_codec
        )));
    }

    gst::init().map_err(|error| AssetError::Discovery(error.to_string()))?;

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let staging = root.join(format!(".{asset_id}.{pid}.{nanos}.mkv.tmp"));

    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staging)
        .map_err(|error| {
            AssetError::Io(format!(
                "failed to create exclusive staging file {}: {error}",
                staging.display()
            ))
        })?;

    let _staging_guard = StagedTemp::new(staging.clone());
    ensure_non_reparse_ancestry(&staging)?;

    let source_span = run_remux_pipeline(source, &staging)?;

    let (hash_after, size_after) = hash_file(source)?;
    if hash_after != hash_before || size_after != size_before {
        return Err(AssetError::InvalidSource(
            "source media mutated during indexed-resume remux".into(),
        ));
    }

    let staged_metadata = validate_media(&staging)?;
    compare_metadata(&source_metadata, &staged_metadata, source_span)?;

    let (staged_sha, staged_size) = hash_file(&staging)?;
    if staged_size == 0 {
        return Err(AssetError::Io(
            "staged derivative is empty after remux".into(),
        ));
    }

    let destination = root.join(format!("{asset_id}.{staged_sha}.mkv"));
    ensure_non_reparse_ancestry(&root)?;

    match fs::hard_link(&staging, &destination) {
        Ok(()) => {
            ensure_non_reparse_ancestry(&destination)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure_non_reparse_ancestry(&destination)?;
            let (existing_sha, existing_size) = hash_file(&destination)?;
            if existing_sha != staged_sha || existing_size != staged_size {
                return Err(AssetError::Io(format!(
                    "destination {} exists but does not match staged derivative \
                     (staged {staged_sha} / {staged_size} bytes, existing {existing_sha} / {existing_size} bytes)",
                    destination.display()
                )));
            }
        }
        Err(error) => return Err(AssetError::Io(error.to_string())),
    }

    Ok(IndexedResumeArtifact {
        media_path: destination,
        sha256: staged_sha,
        size_bytes: staged_size,
    })
}

fn compare_metadata(
    source: &MediaMetadata,
    derivative: &MediaMetadata,
    source_span: u64,
) -> Result<(), AssetError> {
    if derivative.video_streams != source.video_streams {
        return Err(AssetError::UnsupportedMedia(format!(
            "derivative has {} video streams but source has {}",
            derivative.video_streams, source.video_streams
        )));
    }
    if derivative.audio_streams != source.audio_streams {
        return Err(AssetError::UnsupportedMedia(format!(
            "derivative has {} audio streams but source has {}",
            derivative.audio_streams, source.audio_streams
        )));
    }
    if !looks_like_h264(&derivative.video_codec) {
        return Err(AssetError::UnsupportedMedia(format!(
            "derivative video codec {} is not H.264",
            derivative.video_codec
        )));
    }
    if !looks_like_aac(&derivative.audio_codec) {
        return Err(AssetError::UnsupportedMedia(format!(
            "derivative audio codec {} is not AAC",
            derivative.audio_codec
        )));
    }
    let delta = derivative.duration_ns.abs_diff(source_span);
    if delta > DURATION_TOLERANCE_NS {
        return Err(AssetError::UnsupportedMedia(format!(
            "derivative duration deviates from the measured source timeline by {delta} ns (limit 250 ms)"
        )));
    }
    Ok(())
}

fn looks_like_h264(codec: &str) -> bool {
    let codec = codec.to_ascii_lowercase();
    codec.contains("h264") || codec.contains("h.264") || codec == "avc"
}

fn looks_like_aac(codec: &str) -> bool {
    let codec = codec.to_ascii_lowercase();
    codec.contains("aac")
        || codec.contains("mpeg-4 aac")
        || codec.contains("mpeg4 aac")
        || codec.contains("audio/mpeg")
}

fn run_remux_pipeline(source: &Path, staging: &Path) -> Result<u64, AssetError> {
    let source_str = source
        .to_str()
        .ok_or_else(|| AssetError::InvalidSource("source path is not valid UTF-8".into()))?;
    let staging_str = staging
        .to_str()
        .ok_or_else(|| AssetError::Io("staging path is not valid UTF-8".into()))?;

    let pipeline = gst::Pipeline::default();
    let _null_guard = PipelineNullGuard {
        pipeline: &pipeline,
    };

    let filesrc = make_element("filesrc")?;
    filesrc.set_property("location", source_str);

    let demux = make_element("tsdemux")?;

    let video_queue = make_element("queue")?;
    let video_parse = make_element("h264parse")?;
    let video_filter = make_element("capsfilter")?;
    video_filter.set_property("caps", gst::Caps::builder("video/x-h264").build());

    let audio_queue = make_element("queue")?;
    let audio_parse = make_element("aacparse")?;
    let audio_filter = make_element("capsfilter")?;
    audio_filter.set_property(
        "caps",
        gst::Caps::builder("audio/mpeg")
            .field("mpegversion", 4i32)
            .build(),
    );

    let mux = make_element("matroskamux")?;
    mux.set_property("streamable", false);

    let sink = make_element("filesink")?;
    sink.set_property("location", staging_str);

    pipeline
        .add_many(&[
            &filesrc,
            &demux,
            &video_queue,
            &video_parse,
            &video_filter,
            &audio_queue,
            &audio_parse,
            &audio_filter,
            &mux,
            &sink,
        ])
        .map_err(|error| AssetError::Discovery(format!("{error:?}")))?;

    gst::Element::link_many(&[&filesrc, &demux])
        .map_err(|error| AssetError::Discovery(format!("{error:?}")))?;
    gst::Element::link_many(&[&video_queue, &video_parse, &video_filter])
        .map_err(|error| AssetError::Discovery(format!("{error:?}")))?;
    gst::Element::link_many(&[&audio_queue, &audio_parse, &audio_filter])
        .map_err(|error| AssetError::Discovery(format!("{error:?}")))?;
    gst::Element::link_many(&[&mux, &sink])
        .map_err(|error| AssetError::Discovery(format!("{error:?}")))?;

    let video_mux_pad = mux
        .request_pad_simple("video_%u")
        .ok_or_else(|| AssetError::Discovery("matroskamux has no video sink pad".into()))?;
    let video_filter_src = video_filter
        .static_pad("src")
        .ok_or_else(|| AssetError::Discovery("video capsfilter has no src pad".into()))?;
    video_filter_src
        .link(&video_mux_pad)
        .map_err(|error| AssetError::Discovery(format!("{error:?}")))?;

    let audio_mux_pad = mux
        .request_pad_simple("audio_%u")
        .ok_or_else(|| AssetError::Discovery("matroskamux has no audio sink pad".into()))?;
    let audio_filter_src = audio_filter
        .static_pad("src")
        .ok_or_else(|| AssetError::Discovery("audio capsfilter has no src pad".into()))?;
    audio_filter_src
        .link(&audio_mux_pad)
        .map_err(|error| AssetError::Discovery(format!("{error:?}")))?;

    // The TS discoverer estimates duration and can miss a trailing track.
    // Measure the presentation timestamps passed to the mux across both tracks.
    let video_timeline = TrackTimeline::attach(&video_filter_src);
    let audio_timeline = TrackTimeline::attach(&audio_filter_src);

    let video_queue_sink = video_queue
        .static_pad("sink")
        .ok_or_else(|| AssetError::Discovery("video queue has no sink pad".into()))?;
    let audio_queue_sink = audio_queue
        .static_pad("sink")
        .ok_or_else(|| AssetError::Discovery("audio queue has no sink pad".into()))?;

    let video_count = Arc::new(AtomicU32::new(0));
    let audio_count = Arc::new(AtomicU32::new(0));
    let linked = Arc::new(AtomicBool::new(false));
    let rejected = Arc::new(AtomicBool::new(false));

    {
        let video_count = video_count.clone();
        let audio_count = audio_count.clone();
        let linked = linked.clone();
        let rejected = rejected.clone();
        let video_queue_sink = video_queue_sink.clone();
        let audio_queue_sink = audio_queue_sink.clone();
        demux.connect_pad_added(move |_, pad| {
            let caps = match pad.current_caps() {
                Some(caps) if !caps.is_empty() => caps,
                _ => pad.query_caps(None),
            };
            let structure = match caps.structure(0) {
                Some(structure) => structure,
                None => {
                    rejected.store(true, Ordering::SeqCst);
                    return;
                }
            };
            let name = structure.name();
            if name == "video/x-h264" {
                if video_count.fetch_add(1, Ordering::SeqCst) >= 1 {
                    rejected.store(true, Ordering::SeqCst);
                    return;
                }
                if pad.link(&video_queue_sink).is_err() {
                    rejected.store(true, Ordering::SeqCst);
                    return;
                }
            } else if name == "audio/mpeg" {
                let mpegversion = structure.get::<i32>("mpegversion").unwrap_or(0);
                if mpegversion != 4 {
                    rejected.store(true, Ordering::SeqCst);
                    return;
                }
                if audio_count.fetch_add(1, Ordering::SeqCst) >= 1 {
                    rejected.store(true, Ordering::SeqCst);
                    return;
                }
                if pad.link(&audio_queue_sink).is_err() {
                    rejected.store(true, Ordering::SeqCst);
                    return;
                }
            } else {
                rejected.store(true, Ordering::SeqCst);
                return;
            }
            if video_count.load(Ordering::SeqCst) >= 1 && audio_count.load(Ordering::SeqCst) >= 1 {
                linked.store(true, Ordering::SeqCst);
            }
        });
    }

    let bus = pipeline
        .bus()
        .ok_or_else(|| AssetError::Discovery("pipeline is missing a bus".into()))?;

    let run_result: Result<(), AssetError> = (|| {
        pipeline.set_state(gst::State::Playing).map_err(|error| {
            AssetError::Discovery(format!("failed to start pipeline: {error:?}"))
        })?;

        let deadline = Instant::now() + REMUX_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(AssetError::Discovery(
                    "indexed-resume remux exceeded the 120 second wall clock budget".into(),
                ));
            }
            let wait = gst::ClockTime::from_nseconds(remaining.as_nanos() as u64);
            let Some(message) = bus.timed_pop(wait) else {
                return Err(AssetError::Discovery(
                    "indexed-resume remux exceeded the 120 second wall clock budget".into(),
                ));
            };
            match message.view() {
                gst::MessageView::Eos(_) => return Ok(()),
                gst::MessageView::Error(err) => {
                    return Err(AssetError::UnsupportedMedia(format!(
                        "gstreamer indexed-resume remux failed: {} ({:?})",
                        err.error(),
                        err.debug()
                    )));
                }
                _ => {}
            }
        }
    })();

    let stop_result = stop_pipeline(&pipeline);

    if rejected.load(Ordering::SeqCst) {
        return Err(AssetError::UnsupportedMedia(
            "indexed-resume source provided an unsupported extra or non-H.264/AAC stream".into(),
        ));
    }
    run_result?;
    if !linked.load(Ordering::SeqCst) {
        return Err(AssetError::UnsupportedMedia(
            "indexed-resume source did not present both a linked H.264 video and AAC audio stream"
                .into(),
        ));
    }
    stop_result?;
    let (video_start, video_end) = video_timeline.bounds()?;
    let (audio_start, audio_end) = audio_timeline.bounds()?;
    Ok(video_end.max(audio_end) - video_start.min(audio_start))
}
