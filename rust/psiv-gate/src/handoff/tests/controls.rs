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

fn refuse_first_packet(bytes: &[u8], delivered: usize, kind: ErrorKind, reason: &str) {
    let dir = scratch_dir("grant-invalid-header");
    let (parent, child) = seqpacket_pair();
    let locks = (0..delivered)
        .map(|i| locked_temp_file(dir.path(), &format!("header-{i}.lock")))
        .collect::<Vec<_>>();
    let fds = locks.iter().map(|(_, f)| f.as_raw_fd()).collect::<Vec<_>>();
    send_packet(child.as_raw_fd(), bytes, &fds).unwrap();
    drop(child);
    let paths = locks.into_iter().map(|(path, _)| path).collect::<Vec<_>>();
    let error = recv_grant(&parent).unwrap_err();
    assert_eq!(error.kind(), kind, "{error}");
    assert!(error.to_string().contains(reason), "{error}");
    for path in paths {
        assert_closed(&File::open(path).unwrap());
    }
}

#[test]
fn first_packet_count_and_payload_must_agree_and_release_every_lock() {
    let path = Path::new("/test/held");
    refuse_first_packet(b"", 1, ErrorKind::UnexpectedEof, "empty grant packet");
    for (count, delivered, reason) in [
        (0, 1, "declared 0 descriptors"),
        (1, 0, "first packet carried 0"),
        (1, 2, "exceeding expected 1"),
    ] {
        refuse_first_packet(
            &header(path, count),
            delivered,
            ErrorKind::InvalidData,
            reason,
        );
    }
    refuse_first_packet(
        &header(path, MAX_TOTAL_FDS + 1),
        1,
        ErrorKind::InvalidInput,
        "exceeds limit",
    );
}

#[test]
fn invalid_first_packet_fields_release_attached_locks() {
    let base = serde_json::json!({
        "path": "/test/held", "class": "build", "slots": 0, "nested": false, "count": 1
    });
    for bytes in [b"not json".as_slice(), b"[]", br#"{"path":"/test/held"}"#] {
        refuse_first_packet(bytes, 1, ErrorKind::InvalidData, "invalid grant JSON");
    }
    for (key, value, kind, reason) in [
        ("extra", 1.into(), ErrorKind::InvalidData, "unknown field"),
        (
            "slots",
            true.into(),
            ErrorKind::InvalidData,
            "invalid grant JSON",
        ),
        (
            "nested",
            "no".into(),
            ErrorKind::InvalidData,
            "invalid grant JSON",
        ),
        (
            "path",
            "relative".into(),
            ErrorKind::InvalidInput,
            "grant path",
        ),
        ("class", "".into(), ErrorKind::InvalidInput, "grant class"),
    ] {
        let mut bad = base.clone();
        bad[key] = value;
        refuse_first_packet(&serde_json::to_vec(&bad).unwrap(), 1, kind, reason);
    }
}

#[test]
fn a_positional_array_is_not_a_grant_object() {
    refuse_first_packet(
        br#"["/test/held","build",0,false,1]"#,
        1,
        ErrorKind::InvalidData,
        "invalid grant JSON",
    );
}

#[test]
fn a_positional_array_is_not_a_batch_object() {
    let dir = scratch_dir("grant-batch-object");
    let (parent, child) = seqpacket_pair();
    let (first, a) = locked_temp_file(dir.path(), "first.lock");
    let (second, b) = locked_temp_file(dir.path(), "second.lock");
    send_packet(child.as_raw_fd(), &header(&first, 2), &[a.as_raw_fd()]).unwrap();
    send_packet(child.as_raw_fd(), b" [1,1]", &[b.as_raw_fd()]).unwrap();
    drop((a, b, child));
    let err = recv_grant(&parent).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("invalid batch header JSON"),
        "{err}"
    );
    assert_closed(&File::open(&first).unwrap());
    assert_closed(&File::open(&second).unwrap());
}
