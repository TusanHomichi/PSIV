use super::*;
use nix::sys::socket::{setsockopt, sockopt};
use std::path::Path;

fn header(path: &Path, count: usize) -> Vec<u8> {
    serde_json::to_vec(&Grant {
        path: path.to_owned(),
        lock_class: "build".into(),
        slots: 0,
        nested: false,
        count,
    })
    .unwrap()
}

#[test]
fn truncated_control_drops_every_delivered_lock() {
    let dir = scratch_dir("grant-truncated-rights");
    let (parent, child) = seqpacket_pair();
    let (path, file) = locked_temp_file(dir.path(), "partial.lock");
    // A small ancillary buffer fits some of these descriptors, never all.
    // The kernel closes only the undelivered rights. Each installed copy
    // must be released by the receiver, even on MSG_CTRUNC.
    let fds = [file.as_raw_fd(); 8];
    send_packet(child.as_raw_fd(), &header(&path, fds.len()), &fds).unwrap();
    drop(file);
    drop(child);
    let error = recv_grant_with_limits(parent.as_fd(), MAX_GRANT_BYTES, cmsg_space::<[RawFd; 2]>())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("MSG_CTRUNC"), "{error}");
    assert_closed(&File::open(&path).unwrap());
}

#[test]
fn credentials_are_refused_and_every_attached_lock_is_closed() {
    let dir = scratch_dir("grant-credentials");
    let (parent, child) = seqpacket_pair();
    setsockopt(&parent, sockopt::PassCred, &true).unwrap();
    let (path, file) = locked_temp_file(dir.path(), "with-credentials.lock");
    send_packet(child.as_raw_fd(), &header(&path, 1), &[file.as_raw_fd()]).unwrap();
    drop(file);
    drop(child);
    let error = recv_grant(&parent).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("non-SCM_RIGHTS"), "{error}");
    assert_closed(&File::open(&path).unwrap());
}

#[test]
fn incorrect_batch_counts_do_not_keep_any_granted_locks() {
    for (count, declared, delivered, diagnostic) in [
        (2, 1, 2, "declared 1 descriptor"),
        (2, 2, 2, "exceeding grant count"),
        (3, 2, 1, "declared 2 descriptor"),
        (2, 0, 1, "count 0"),
        (2, MAX_FDS_PER_BATCH + 1, 1, "count 254"),
    ] {
        let dir = scratch_dir("grant-incorrect-count");
        let (parent, child) = seqpacket_pair();
        let (first, a) = locked_temp_file(dir.path(), "first.lock");
        let (second, b) = locked_temp_file(dir.path(), "second.lock");
        send_packet(child.as_raw_fd(), &header(&first, count), &[a.as_raw_fd()]).unwrap();
        let batch = serde_json::to_vec(&BatchHeader {
            batch: 1,
            count: declared,
        })
        .unwrap();
        send_packet(child.as_raw_fd(), &batch, &vec![b.as_raw_fd(); delivered]).unwrap();
        drop((a, b, child));
        let error = recv_grant(&parent).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_closed(&File::open(&first).unwrap());
        assert_closed(&File::open(&second).unwrap());
    }
}

#[test]
fn receivers_refuse_stream_and_datagram_sockets_before_reading() {
    for kind in [SockType::Stream, SockType::Datagram] {
        let (receiver, peer) = socketpair(
            AddressFamily::Unix,
            kind,
            None,
            SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
        )
        .unwrap();
        let err = recv_grant(&receiver).unwrap_err();
        assert!(err.to_string().contains("SEQPACKET"), "{err}");
        drop(peer);
    }
}
