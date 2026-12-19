//! A replay under a reservation has a bounded shutdown grace. Stop reading
//! evidence on cancellation without ever accepting the digest of a prefix.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Default runtime pack directory name inside the repository root.
pub const RUNTIME_PACK_NAME: &str = "runtime-pack";

/// Open without waiting for a FIFO writer. Callers must inspect the open
/// handle before reading so a file swap cannot bypass the regular-file check.
pub(crate) fn open_input(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    options.read(true).open(path)
}

/// Require an unaliased file before decoding or comparing an artifact.
pub(crate) fn require_regular_non_symlink_file(
    path: &Path,
    label: &str,
) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|error| format!("missing or unreadable {label} {}: {error}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("refusing symlink {label}: {}", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(format!("{label} must have one link: {}", path.display()));
        }
    }
    if !meta.is_file() {
        return Err(format!("{label} is not a regular file: {}", path.display()));
    }
    Ok(meta)
}

/// Read an independent output from a producer, without following an alias.
pub(crate) fn read_artifact(path: &Path, label: &str) -> Result<Vec<u8>, String> {
    Scan::Complete.read_artifact(path, label)
}

/// Read from the same regular handle we checked, including after an
/// external tool has been allowed to observe or change the file path.
pub(crate) fn read_regular_input(path: &Path) -> io::Result<Vec<u8>> {
    Scan::Complete.read_regular_input(path)
}

/// Streaming SHA-256 hex digest of a regular file.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    Scan::Complete.sha256_file(path)
}

#[derive(Clone, Copy)]
pub(crate) enum Scan<'a> {
    /// Standalone evidence queries and callers that must finish their reads.
    Complete,
    UntilStop(Option<&'a AtomicBool>),
}

impl Scan<'_> {
    pub(crate) fn check(self) -> Result<(), String> {
        if let Self::UntilStop(cancel) = self
            && let Some(reason) = crate::driver::interruption_reason(cancel)
        {
            return Err(reason);
        }
        Ok(())
    }

    fn open_artifact(self, path: &Path, label: &str) -> Result<File, String> {
        self.check()?;
        let expected = require_regular_non_symlink_file(path, label)?;
        let io_error = |error| format!("cannot read {label} {}: {error}", path.display());
        let file = open_input(path).map_err(io_error)?;
        let opened = file.metadata().map_err(io_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if opened.nlink() != 1
                || (expected.dev(), expected.ino()) != (opened.dev(), opened.ino())
            {
                return Err(format!("{label} changed while opening {}", path.display()));
            }
        }
        if !opened.is_file() || opened.len() != expected.len() {
            return Err(format!("{label} changed while opening {}", path.display()));
        }
        Ok(file)
    }

    pub(crate) fn sha256_artifact(self, path: &Path, label: &str) -> Result<String, String> {
        let file = self.open_artifact(path, label)?;
        kit_oracle::sha256_reader(self.reader(file))
            .map_err(|error| format!("cannot hash {label} {}: {error}", path.display()))
    }

    pub(crate) fn read_artifact(self, path: &Path, label: &str) -> Result<Vec<u8>, String> {
        let file = self.open_artifact(path, label)?;
        let mut bytes = Vec::new();
        self.reader(file)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {label} {}: {error}", path.display()))?;
        Ok(bytes)
    }

    pub(crate) fn read_regular_input(self, path: &Path) -> io::Result<Vec<u8>> {
        self.check().map_err(io::Error::other)?;
        let file = open_input(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut bytes = Vec::new();
        self.reader(file).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub(crate) fn sha256_file(self, path: &Path) -> Result<String, String> {
        self.check()?;
        let file =
            open_input(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
        let meta = file
            .metadata()
            .map_err(|error| format!("cannot stat {}: {error}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        kit_oracle::sha256_reader(self.reader(file))
            .map_err(|error| format!("cannot hash {}: {error}", path.display()))
    }

    pub(crate) fn sha256_bytes(self, bytes: &[u8]) -> Result<String, String> {
        kit_oracle::sha256_reader(self.reader(bytes)).map_err(|error| error.to_string())
    }

    pub(crate) fn save_hash(self, bytes: &[u8]) -> Result<u64, String> {
        use psiv_runtime::tape::{extend_fnv1a64, fnv1a64};

        self.check()?;
        bytes.chunks(CHUNK).try_fold(fnv1a64(b""), |hash, chunk| {
            self.check()?;
            Ok(extend_fnv1a64(hash, chunk))
        })
    }

    pub(crate) fn json<T: serde::de::DeserializeOwned>(
        self,
        bytes: &[u8],
    ) -> serde_json::Result<T> {
        serde_json::from_reader(io::BufReader::new(self.reader(bytes)))
    }

    pub(crate) fn reader<R: Read>(self, inner: R) -> impl Read {
        CheckedReader { scan: self, inner }
    }
}

// read_to_end can grow its buffer to the size of the file. Keep a stop
// check between bounded reads even for a sparse input with a large size.
const CHUNK: usize = 64 * 1024;

struct CheckedReader<'a, R> {
    scan: Scan<'a>,
    inner: R,
}

impl<R: Read> Read for CheckedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Interrupted is a retry request to both read_to_end and sha256_reader.
        self.scan.check().map_err(io::Error::other)?;
        let n = buf.len().min(CHUNK);
        self.inner.read(&mut buf[..n])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    struct StopAfterFirstRead<'a>(&'a AtomicBool);

    impl Read for StopAfterFirstRead<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert!(
                !self.0.swap(true, Ordering::Release),
                "read again after cancellation"
            );
            buf[0] = 1;
            Ok(1)
        }
    }

    #[test]
    fn declarations_and_tapes_observe_the_same_stop_before_opening_inputs() {
        use crate::tape::evidence::ReplayInput;
        use std::path::Path;
        let stop = AtomicBool::new(true);
        let scan = Scan::UntilStop(Some(&stop));
        let path = Path::new("");
        assert_eq!(
            scan.load_checkpoints(path).unwrap_err().to_string(),
            "interrupted"
        );
        assert_eq!(
            scan.load_observation_requests(Some(path), None)
                .unwrap_err()
                .to_string(),
            "interrupted"
        );
        let failure = ReplayInput::read_with_runs(path, None, scan, |_, _| {
            panic!("decoded after cancellation")
        });
        assert_eq!(failure.err().as_deref(), Some("interrupted"));
        assert!(
            scan.json::<String>(br#""hello""#)
                .unwrap_err()
                .to_string()
                .contains("interrupted")
        );
        assert!(scan.sha256_bytes(b"content").is_err());
        assert!(scan.save_hash(b"save").is_err());
    }

    #[test]
    fn large_reads_and_decoding_stop_at_chunk_boundaries() {
        let stop = AtomicBool::new(false);
        let scan = Scan::UntilStop(Some(&stop));
        let mut data = vec![b' '; 3 * CHUNK];
        let mut output = vec![0; data.len()];
        {
            let mut reader = scan.reader(&data[..]);
            assert_eq!(reader.read(&mut output).unwrap(), CHUNK);
            stop.store(true, Ordering::Release);
            assert!(reader.read(&mut output).is_err());
        }
        stop.store(false, Ordering::Release);
        assert_eq!(
            scan.save_hash(&data).unwrap(),
            psiv_runtime::tape::fnv1a64(&data)
        );
        data.push(b'1');
        assert_eq!(scan.json::<u64>(&data).unwrap(), 1);
        let mut prefix = Vec::new();
        let err = scan
            .reader(StopAfterFirstRead(&stop))
            .read_to_end(&mut prefix)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert_eq!(prefix, [1]);
    }

    #[test]
    fn cancellation_during_a_hash_aborts_without_retrying_or_certifying_a_prefix() {
        let stop = AtomicBool::new(false);
        let scan = Scan::UntilStop(Some(&stop));
        let error = kit_oracle::sha256_reader(scan.reader(StopAfterFirstRead(&stop))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert!(stop.load(Ordering::Acquire));
        let bytes = b"still readable for diagnostics";
        assert_eq!(
            kit_oracle::sha256_reader(Scan::Complete.reader(&bytes[..])).unwrap(),
            crate::sha256(bytes)
        );
    }
}
