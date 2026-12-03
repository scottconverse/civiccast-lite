use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
use rustix::fs::{Mode, OFlags};
use same_file::Handle as SameFileHandle;
use sha2::{Digest, Sha256};

pub(super) struct VerifiedIndexedResume {
    pub(super) media_path: PathBuf,
    identity: SameFileHandle,
    stamp: FileStamp,
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    size_bytes: u64,
    #[cfg(unix)]
    mtime_secs: i64,
    #[cfg(unix)]
    mtime_nanos: i64,
    #[cfg(unix)]
    ctime_secs: i64,
    #[cfg(unix)]
    ctime_nanos: i64,
    #[cfg(windows)]
    last_write_time: u64,
}

impl FileStamp {
    fn from_metadata(metadata: &std::fs::Metadata) -> Result<Self, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(FileStamp {
                size_bytes: metadata.len(),
                mtime_secs: metadata.mtime(),
                mtime_nanos: metadata.mtime_nsec(),
                ctime_secs: metadata.ctime(),
                ctime_nanos: metadata.ctime_nsec(),
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            Ok(FileStamp {
                size_bytes: metadata.len(),
                last_write_time: metadata.last_write_time(),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = metadata;
            Err("unsupported platform for authenticated derivative".into())
        }
    }
}

/// Open a regular, immutable, read-only file with a pinned identity handle.
///
/// - Unix: `O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK` via rustix; the
///   returned `File` gives us dev/ino through `same_file::Handle`.
/// - Windows: `share_mode(FILE_SHARE_READ)` denies writes/renames/deletes for
///   the whole time the handle is held, and `custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)`
///   inspected and rejected before any content is trusted.
fn open_pinned_readonly(path: &Path) -> std::io::Result<File> {
    let file = open_pinned_readonly_raw(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(unix)]
fn open_pinned_readonly_raw(path: &Path) -> std::io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let fd = rustix::fs::open(path, flags, Mode::empty())
        .map_err(|errno| std::io::Error::from_raw_os_error(errno.raw_os_error()))?;
    Ok(File::from(fd))
}

#[cfg(windows)]
fn open_pinned_readonly_raw(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "refusing a reparse point (symlink, junction, or mount point)",
        ));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_pinned_readonly_raw(_path: &Path) -> std::io::Result<File> {
    Err(std::io::Error::new(
        ErrorKind::Unsupported,
        "pinned readonly open is not implemented for this platform",
    ))
}
#[cfg(test)]
pub(super) fn prepare_indexed_resume(
    path: &Path,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<VerifiedIndexedResume, String> {
    prepare_indexed_resume_common(path, expected_sha256, expected_size, None, None)
}

pub(super) fn prepare_indexed_resume_controlled(
    path: &Path,
    expected_sha256: &str,
    expected_size: u64,
    cancel: &AtomicBool,
) -> Result<VerifiedIndexedResume, String> {
    const MAX_DURATION: Duration = Duration::from_secs(120);
    prepare_indexed_resume_common(
        path,
        expected_sha256,
        expected_size,
        Some(cancel),
        Some(MAX_DURATION),
    )
}

fn prepare_indexed_resume_common(
    path: &Path,
    expected_sha256: &str,
    expected_size: u64,
    cancel: Option<&AtomicBool>,
    max_duration: Option<Duration>,
) -> Result<VerifiedIndexedResume, String> {
    let mut file = open_pinned_readonly(path)
        .map_err(|error| format!("could not open derivative: {error}"))?;

    let metadata = file
        .metadata()
        .map_err(|error| format!("could not read derivative metadata: {error}"))?;
    let stamp_before = FileStamp::from_metadata(&metadata)?;
    if stamp_before.size_bytes != expected_size {
        return Err(format!(
            "the indexed-resume derivative size is {}, expected {}",
            stamp_before.size_bytes, expected_size
        ));
    }

    let started = Instant::now();
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        if let Some(cancel) = cancel {
            if cancel.load(Ordering::Acquire) {
                return Err("the indexed-resume verification was cancelled".into());
            }
        }
        if let Some(max_duration) = max_duration {
            if started.elapsed() > max_duration {
                return Err(format!(
                    "the indexed-resume verification exceeded {} seconds",
                    max_duration.as_secs()
                ));
            }
        }
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("could not read derivative: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = format!("{:x}", hasher.finalize());
    if !digest.eq_ignore_ascii_case(expected_sha256) {
        return Err("the indexed-resume derivative digest does not match".into());
    }

    let metadata = file
        .metadata()
        .map_err(|error| format!("could not re-read derivative metadata: {error}"))?;
    let stamp_after = FileStamp::from_metadata(&metadata)?;
    if stamp_before != stamp_after {
        return Err("the indexed-resume derivative changed during authentication".into());
    }

    let identity = SameFileHandle::from_file(file)
        .map_err(|error| format!("could not determine derivative identity: {error}"))?;

    Ok(VerifiedIndexedResume {
        media_path: path.to_path_buf(),
        identity,
        stamp: stamp_after,
    })
}

/// Take-time check: no digest is recomputed. We reopen the same path with the
/// same strict policy, compare identity (dev/ino on Unix, volume/file index on
/// Windows; the pinned `same_file::Handle` guarantees the inode cannot be
/// substituted on Windows), compare size, and compare the metadata stamp so
/// any in-place drift (even one whose mtime has been restored) is caught by
/// ctime on Unix or denied outright on Windows.
pub(super) fn verify_indexed_resume_file(resume: &VerifiedIndexedResume) -> Result<(), String> {
    let fresh_file = open_pinned_readonly(&resume.media_path)
        .map_err(|error| format!("could not reopen derivative: {error}"))?;

    let metadata = fresh_file
        .metadata()
        .map_err(|error| format!("could not read derivative metadata: {error}"))?;
    let fresh_stamp = FileStamp::from_metadata(&metadata)?;
    if fresh_stamp.size_bytes != resume.stamp.size_bytes {
        return Err(format!(
            "the indexed-resume derivative size is {}, expected {}",
            fresh_stamp.size_bytes, resume.stamp.size_bytes
        ));
    }

    let fresh_identity = SameFileHandle::from_file(fresh_file)
        .map_err(|error| format!("could not determine derivative identity: {error}"))?;
    if fresh_identity != resume.identity {
        return Err(
            "the indexed-resume derivative was replaced with a different file (inode mismatch)"
                .into(),
        );
    }

    if fresh_stamp != resume.stamp {
        return Err("the indexed-resume derivative changed since preparation".into());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare_bytes(dir: &Path, name: &str, bytes: &[u8]) -> (PathBuf, VerifiedIndexedResume) {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        let sha = format!("{:x}", Sha256::digest(bytes));
        let resume = prepare_indexed_resume(&path, &sha, bytes.len() as u64).unwrap();
        (path, resume)
    }

    #[test]
    fn prepare_rejects_corrupted_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ts");
        std::fs::write(&path, b"real").unwrap();
        let wrong = format!("{:x}", Sha256::digest(b"fake"));
        let err = prepare_indexed_resume(&path, &wrong, 4)
            .err()
            .expect("identity mismatch must be rejected");
        assert!(err.contains("digest"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn verify_detects_same_size_change() {
        let dir = tempfile::tempdir().unwrap();
        let (path, resume) = prepare_bytes(dir.path(), "a.ts", b"original");
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(verify_indexed_resume_file(&resume).is_ok());

        std::fs::write(&path, b"modified").unwrap();
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(mtime);
        }
        assert!(
            verify_indexed_resume_file(&resume).is_err(),
            "same-size change must be detected"
        );
    }

    #[cfg(unix)]
    #[test]
    fn verify_detects_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let (path, resume) = prepare_bytes(dir.path(), "a.ts", b"original");
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();

        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"original").unwrap();
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(mtime);
        }
        assert!(
            verify_indexed_resume_file(&resume).is_err(),
            "replacement must be detected"
        );
    }

    #[cfg(windows)]
    #[test]
    fn verify_blocks_writes_while_handle_held() {
        let dir = tempfile::tempdir().unwrap();
        let (path, resume) = prepare_bytes(dir.path(), "a.ts", b"original");
        assert!(std::fs::write(&path, b"modified").is_err());
        assert!(verify_indexed_resume_file(&resume).is_ok());
    }
}
