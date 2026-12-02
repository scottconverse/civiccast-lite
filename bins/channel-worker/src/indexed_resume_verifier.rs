use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use super::indexed_resume_identity::{VerifiedIndexedResume, prepare_indexed_resume_controlled};

/// Exact identity of one pending verification. Compared case-insensitively for
/// the digest, byte-for-byte for the path and size.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PreparationIdentity {
    pub(super) asset_id: String,
    pub(super) media_path: PathBuf,
    pub(super) sha256: String,
    pub(super) size_bytes: u64,
}

impl PreparationIdentity {
    pub(super) fn matches(&self, other: &Self) -> bool {
        self.asset_id == other.asset_id
            && self.size_bytes == other.size_bytes
            && self.media_path == other.media_path
            && self.sha256.eq_ignore_ascii_case(&other.sha256)
    }
}

pub(super) enum PrepPoll {
    Pending,
    Completed(Result<VerifiedIndexedResume, String>),
}

/// Per-asset pending preparation. Dropping this cancels the worker (the
/// cancel flag is released; the worker observes it in its digest loop and
/// exits on its own — `Drop` never joins).
pub(super) struct PendingPreparation {
    identity: PreparationIdentity,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<VerifiedIndexedResume, String>>,
}

impl PendingPreparation {
    pub(super) fn identity(&self) -> &PreparationIdentity {
        &self.identity
    }

    /// The caller discards this job after receiving its terminal result.
    pub(super) fn poll(&mut self) -> PrepPoll {
        match self.rx.try_recv() {
            Ok(result) => PrepPoll::Completed(result),
            Err(TryRecvError::Empty) => PrepPoll::Pending,
            Err(TryRecvError::Disconnected) => PrepPoll::Completed(Err(
                "the verification worker ended without reporting a result".into(),
            )),
        }
    }
}

impl Drop for PendingPreparation {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        // Deliberately do not join: a slow disk read would otherwise block
        // the worker command loop. The worker sees `cancel` between reads
        // and exits on its own; the JoinHandle drop detaches.
    }
}

pub(super) fn spawn(identity: PreparationIdentity) -> Result<PendingPreparation, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let worker_cancel = Arc::clone(&cancel);
    let path = identity.media_path.clone();
    let sha = identity.sha256.clone();
    let size = identity.size_bytes;
    let thread_name = format!("indexed-resume-verify-{}", identity.asset_id);

    let _worker = thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let result =
                prepare_indexed_resume_controlled(&path, &sha, size, worker_cancel.as_ref());
            let _ = tx.send(result);
        })
        .map_err(|error| format!("could not spawn verification worker: {error}"))?;

    Ok(PendingPreparation {
        identity,
        cancel,
        rx,
    })
}
