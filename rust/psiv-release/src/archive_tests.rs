use super::*;
use psiv_testkit::scratch_dir;

#[test]
fn tar_gz_roundtrip_preserves_long_pax_paths_and_permissions() {
    let dir = scratch_dir("arch-tar-pax");
    let arc = dir.join("test.tar.gz");
    let long_name = format!(
        "PSIV-1.2.3-linux-x86_64/{}/portabilité/bin.sh",
        "segment_very_long_for_ustar_".repeat(5)
    );
    let entries = [
        ArchiveEntry {
            name: &long_name,
            data: b"#!/bin/sh\necho hi\n",
            executable: true,
        },
        ArchiveEntry {
            name: "PSIV-1.2.3-linux-x86_64/readme.txt",
            data: b"plain text",
            executable: false,
        },
    ];
    write_tar_gz_entries(&arc, &entries).expect("write tar.gz");
    let listed = archive_files(&arc).expect("list tar.gz");
    assert_eq!(listed.get(&long_name), Some(&true));
    assert_eq!(
        listed.get("PSIV-1.2.3-linux-x86_64/readme.txt"),
        Some(&false)
    );

    let out = dir.join("out");
    unpack_with(&arc, &out, false, &mut crate::system_run).expect("unpack tar.gz");
    assert_eq!(
        fs::read(out.join(&long_name)).expect("read long file"),
        b"#!/bin/sh\necho hi\n"
    );
    assert!(crate::is_executable(&out.join(&long_name)));
    #[cfg(unix)]
    assert!(!crate::is_executable(
        &out.join("PSIV-1.2.3-linux-x86_64/readme.txt")
    ));
}

#[test]
fn zip_roundtrip_preserves_utf8_crc_and_permissions() {
    let dir = scratch_dir("arch-zip-rt");
    let arc = dir.join("test.zip");
    let entries = [
        ArchiveEntry {
            name: "dir/run (portabilité)",
            data: b"payload-data",
            executable: true,
        },
        ArchiveEntry {
            name: "dir/data.txt",
            data: b"non-exec",
            executable: false,
        },
    ];
    write_zip_entries(&arc, &entries).expect("write zip");
    let listed = archive_files(&arc).expect("list zip");
    assert_eq!(listed.get("dir/run (portabilité)"), Some(&true));
    assert_eq!(listed.get("dir/data.txt"), Some(&false));

    let out = dir.join("out");
    extract_zip(&arc, &out).expect("extract zip");
    assert_eq!(
        fs::read(out.join("dir/run (portabilité)")).expect("read exec"),
        b"payload-data"
    );
    assert!(crate::is_executable(&out.join("dir/run (portabilité)")));
    assert_eq!(
        read_zip_entry(&arc, "dir/data.txt").expect("read"),
        b"non-exec"
    );

    // Flip a byte in the stored CRC of the first Central Directory entry and confirm mismatch fails.
    let mut raw = fs::read(&arc).expect("read zip bytes");
    let cd_pos = raw
        .windows(4)
        .position(|w| w == 0x0201_4b50_u32.to_le_bytes())
        .expect("find first central directory header");
    raw[cd_pos + 16] ^= 0xff;
    let bad = dir.join("corrupt.zip");
    fs::write(&bad, raw).expect("write corrupt zip");
    assert!(extract_zip(&bad, &dir.join("out-bad")).is_err());
}

#[test]
fn zip_and_tar_reject_path_traversal() {
    let dir = scratch_dir("arch-trav");
    let parent_trav = ["..", "escape.txt"].join("/");
    for unsafe_name in [parent_trav.as_str(), "/abs/escape.txt"] {
        let zip_path = dir.join("bad.zip");
        write_zip_entries(
            &zip_path,
            &[ArchiveEntry {
                name: unsafe_name,
                data: b"bad",
                executable: false,
            }],
        )
        .expect("write bad zip");
        assert!(extract_zip(&zip_path, &dir.join("z")).is_err());

        let tgz_path = dir.join("bad.tar.gz");
        write_tar_gz_entries(
            &tgz_path,
            &[ArchiveEntry {
                name: unsafe_name,
                data: b"bad",
                executable: false,
            }],
        )
        .expect("write bad tgz");
        assert!(unpack_with(&tgz_path, &dir.join("t"), false, &mut crate::system_run).is_err());
    }
}

#[test]
fn zip_reads_bit3_data_descriptor_via_central_directory() {
    let dir = scratch_dir("arch-dd");
    let path = dir.join("dd.zip");
    let payload = b"hello data descriptor";
    let crc = crc32fast::hash(payload);
    let name = b"file.txt";
    let mut out = File::create(&path).expect("create dd.zip");

    // LFH with flag 0x0008 and zeroed crc/sizes; stored method = 0.
    let mut lfh = [0_u8; 30];
    lfh[0..4].copy_from_slice(&0x0403_4b50_u32.to_le_bytes());
    lfh[4..6].copy_from_slice(&20_u16.to_le_bytes());
    lfh[6..8].copy_from_slice(&0x0008_u16.to_le_bytes());
    lfh[12..14].copy_from_slice(&0x0021_u16.to_le_bytes());
    lfh[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
    out.write_all(&lfh).unwrap();
    out.write_all(name).unwrap();
    out.write_all(payload).unwrap();
    // 16-byte data descriptor (with signature 0x08074b50).
    out.write_all(&0x0807_4b50_u32.to_le_bytes()).unwrap();
    out.write_all(&crc.to_le_bytes()).unwrap();
    out.write_all(&(payload.len() as u32).to_le_bytes())
        .unwrap();
    out.write_all(&(payload.len() as u32).to_le_bytes())
        .unwrap();

    let cd_offset = 30 + name.len() as u32 + payload.len() as u32 + 16;
    let mut cdh = [0_u8; 46];
    cdh[0..4].copy_from_slice(&0x0201_4b50_u32.to_le_bytes());
    cdh[4..6].copy_from_slice(&((3_u16 << 8) | 20).to_le_bytes());
    cdh[6..8].copy_from_slice(&20_u16.to_le_bytes());
    cdh[8..10].copy_from_slice(&0x0008_u16.to_le_bytes());
    cdh[14..16].copy_from_slice(&0x0021_u16.to_le_bytes());
    cdh[16..20].copy_from_slice(&crc.to_le_bytes());
    cdh[20..24].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    cdh[24..28].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    cdh[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
    cdh[38..42].copy_from_slice(&(0o100_644_u32 << 16).to_le_bytes());
    out.write_all(&cdh).unwrap();
    out.write_all(name).unwrap();

    let cd_size = 46 + name.len() as u32;
    let mut eocd = [0_u8; 22];
    eocd[0..4].copy_from_slice(&0x0605_4b50_u32.to_le_bytes());
    eocd[8..10].copy_from_slice(&1_u16.to_le_bytes());
    eocd[10..12].copy_from_slice(&1_u16.to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
    out.write_all(&eocd).unwrap();

    assert_eq!(read_zip_entry(&path, "file.txt").expect("read dd"), payload);
}
