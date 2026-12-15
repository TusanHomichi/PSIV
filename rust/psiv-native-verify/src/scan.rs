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

    pub(crate) fn reader<R: Read>(self, inner: R) -> impl Read {
        CheckedReader { scan: self, inner }
    }
}

struct CheckedReader<'a, R> {
    scan: Scan<'a>,
    inner: R,
}

impl<R: Read> Read for CheckedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Interrupted is a retry request to both read_to_end and sha256_reader.
        self.scan.check().map_err(io::Error::other)?;
        self.inner.read(buf)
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
