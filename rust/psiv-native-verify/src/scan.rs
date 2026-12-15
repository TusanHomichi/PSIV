//! A replay under a reservation has a bounded shutdown grace. Stop reading
//! evidence on cancellation without ever accepting the digest of a prefix.
use std::io::{self, Read};
use std::sync::atomic::AtomicBool;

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
