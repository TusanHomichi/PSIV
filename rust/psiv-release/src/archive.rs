//! `.tar.gz` and `.zip` archive creation, inspection, and extraction.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use flate2::Compression;
use flate2::read::{DeflateDecoder, GzDecoder};
use flate2::write::{DeflateEncoder, GzEncoder};

use crate::{ReleaseError, Runner, host_is_linux, system_run};

/// Synthetic entry for programmatic `.tar.gz` / `.zip` creation in tests.
#[derive(Debug, Clone, Copy)]
pub struct ArchiveEntry<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
    pub executable: bool,
}

fn validate_relative_path(raw: &str) -> Result<PathBuf, ReleaseError> {
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ReleaseError(format!("invalid empty archive path {raw:?}")));
    }
    let path = Path::new(trimmed);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ReleaseError(format!("unsafe archive path {raw:?}")));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(ReleaseError(format!("unsafe archive path {raw:?}")));
    }
    Ok(clean)
}

fn read_u16_le(slice: &[u8]) -> u16 {
    u16::from_le_bytes([slice[0], slice[1]])
}

fn read_u32_le(slice: &[u8]) -> u32 {
    u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
}

fn read_u64_le(slice: &[u8]) -> u64 {
    u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ])
}

fn write_tar_header(
    out: &mut impl Write,
    name: &str,
    mode: u32,
    size: u64,
    typeflag: u8,
) -> Result<(), ReleaseError> {
    if (name.len() > 100 || !name.is_ascii()) && !name.is_empty() {
        // Emit PAX extended header for path so long or non-ASCII filenames never truncate silently.
        let mut pax = Vec::new();
        let payload = format!("path={name}\n");
        let mut total = payload.len() + 3;
        loop {
            let record = format!("{total} {payload}");
            if record.len() == total {
                pax.extend_from_slice(record.as_bytes());
                break;
            }
            total = payload.len() + total.to_string().len() + 1;
        }
        write_tar_header(out, "PaxHeader", 0o644, pax.len() as u64, b'x')?;
        out.write_all(&pax)?;
        let rem = pax.len() % 512;
        if rem != 0 {
            out.write_all(&vec![0_u8; 512 - rem])?;
        }
    }
    let mut hdr = [0_u8; 512];
    let mut short_len = name.len().min(100);
    while !name.is_char_boundary(short_len) {
        short_len -= 1;
    }
    hdr[..short_len].copy_from_slice(&name.as_bytes()[..short_len]);
    hdr[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
    hdr[108..116].copy_from_slice(b"0000000\0");
    hdr[116..124].copy_from_slice(b"0000000\0");
    hdr[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    hdr[136..148].copy_from_slice(b"00000000000\0");
    hdr[148..156].fill(b' ');
    hdr[156] = typeflag;
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
    hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.write_all(&hdr)?;
    Ok(())
}

/// Write a `.tar.gz` archive containing `entries`.
pub fn write_tar_gz_entries(path: &Path, entries: &[ArchiveEntry<'_>]) -> Result<(), ReleaseError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(path)?;
    let mut gz = GzEncoder::new(file, Compression::default());
    for entry in entries {
        let mode = if entry.executable { 0o755 } else { 0o644 };
        write_tar_header(&mut gz, entry.name, mode, entry.data.len() as u64, b'0')?;
        gz.write_all(entry.data)?;
        let rem = entry.data.len() % 512;
        if rem != 0 {
            gz.write_all(&vec![0_u8; 512 - rem])?;
        }
    }
    gz.write_all(&[0_u8; 1024])?;
    gz.finish()?;
    Ok(())
}

fn walk_sorted(
    dir: &Path,
    base: &Path,
    out: &mut Vec<(String, PathBuf, bool, bool)>,
) -> Result<(), ReleaseError> {
    let mut children: Vec<fs::DirEntry> = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        let p = entry.path();
        let rel = p
            .strip_prefix(base)
            .map_err(|e| ReleaseError(e.to_string()))?;
        let rel_posix = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let meta = fs::metadata(&p)?;
        if meta.is_dir() {
            out.push((rel_posix, p.clone(), true, true));
            walk_sorted(&p, base, out)?;
        } else {
            let exec = crate::is_executable(&p);
            out.push((rel_posix, p, false, exec));
        }
    }
    Ok(())
}

/// Package `folder` into `archive_path` as `.tar.gz` under root folder `arc_name`.
pub fn write_tar_gz_dir(
    folder: &Path,
    arc_name: &str,
    archive_path: &Path,
) -> Result<(), ReleaseError> {
    let file = File::create(archive_path)?;
    let mut gz = GzEncoder::new(file, Compression::default());
    write_tar_header(&mut gz, arc_name, 0o755, 0, b'5')?;
    let mut items = Vec::new();
    walk_sorted(folder, folder, &mut items)?;
    for (rel, path, is_dir, exec) in items {
        let arc = format!("{arc_name}/{rel}");
        if is_dir {
            write_tar_header(&mut gz, &arc, 0o755, 0, b'5')?;
        } else {
            let data = fs::read(&path)?;
            let mode = if exec { 0o755 } else { 0o644 };
            write_tar_header(&mut gz, &arc, mode, data.len() as u64, b'0')?;
            gz.write_all(&data)?;
            let rem = data.len() % 512;
            if rem != 0 {
                gz.write_all(&vec![0_u8; 512 - rem])?;
            }
        }
    }
    gz.write_all(&[0_u8; 1024])?;
    gz.finish()?;
    Ok(())
}

fn parse_octal(field: &[u8]) -> Result<u64, ReleaseError> {
    let text = std::str::from_utf8(field)
        .unwrap_or("")
        .trim_end_matches(['\0', ' ']);
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8)
        .map_err(|_| ReleaseError(format!("invalid tar octal header value {text:?}")))
}

fn tar_cstr(field: &[u8]) -> &str {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end]).unwrap_or("")
}

fn parse_pax_path(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).ok()?;
    for line in text.lines() {
        if let Some((_, rest)) = line.split_once(' ')
            && let Some(path) = rest.strip_prefix("path=")
        {
            return Some(path.to_owned());
        }
    }
    None
}

fn read_tar_gz<F>(archive: &Path, mut visitor: F) -> Result<(), ReleaseError>
where
    F: FnMut(&str, u32, bool, &[u8]) -> Result<(), ReleaseError>,
{
    let file = File::open(archive)?;
    let mut gz = GzDecoder::new(file);
    let mut pax_path: Option<String> = None;
    let mut gnu_longname: Option<String> = None;
    let mut hdr = [0_u8; 512];
    loop {
        match gz.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.into()),
        }
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let mode = parse_octal(&hdr[100..108])? as u32;
        let size = parse_octal(&hdr[124..136])? as usize;
        let typeflag = hdr[156];
        let mut data = vec![0_u8; size];
        gz.read_exact(&mut data)?;
        let rem = size % 512;
        if rem != 0 {
            let mut pad = [0_u8; 512];
            gz.read_exact(&mut pad[..512 - rem])?;
        }
        if typeflag == b'x' {
            pax_path = parse_pax_path(&data);
            continue;
        }
        if typeflag == b'g' {
            continue;
        }
        if typeflag == b'L' {
            gnu_longname = Some(
                String::from_utf8_lossy(&data)
                    .trim_end_matches('\0')
                    .to_owned(),
            );
            continue;
        }
        let raw_name = tar_cstr(&hdr[0..100]);
        let prefix = tar_cstr(&hdr[345..500]);
        let name = pax_path
            .take()
            .or_else(|| gnu_longname.take())
            .unwrap_or_else(|| {
                if prefix.is_empty() {
                    raw_name.to_owned()
                } else {
                    format!("{prefix}/{raw_name}")
                }
            });
        let is_dir = typeflag == b'5' || name.ends_with('/');
        visitor(&name, mode, is_dir, &data)?;
    }
    Ok(())
}

/// Write a `.zip` archive containing synthetic entries.
pub fn write_zip_entries(path: &Path, entries: &[ArchiveEntry<'_>]) -> Result<(), ReleaseError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let items: Vec<(&str, bool, &[u8], bool)> = entries
        .iter()
        .map(|e| (e.name, false, e.data, e.executable))
        .collect();
    write_zip_raw(path, &items)
}

/// Package `folder` into `archive_path` as `.zip` under root folder `arc_name`.
pub fn write_zip_dir(
    folder: &Path,
    arc_name: &str,
    archive_path: &Path,
) -> Result<(), ReleaseError> {
    let mut items = Vec::new();
    walk_sorted(folder, folder, &mut items)?;
    let mut loaded = Vec::with_capacity(items.len());
    for (rel, path, is_dir, exec) in items {
        let data = if is_dir { Vec::new() } else { fs::read(&path)? };
        let name = if is_dir {
            format!("{arc_name}/{rel}/")
        } else {
            format!("{arc_name}/{rel}")
        };
        loaded.push((name, is_dir, data, exec));
    }
    let refs: Vec<(&str, bool, &[u8], bool)> = loaded
        .iter()
        .map(|(n, d, b, e)| (n.as_str(), *d, b.as_slice(), *e))
        .collect();
    write_zip_raw(archive_path, &refs)
}

struct CdRecord {
    name: Vec<u8>,
    flags: u16,
    method: u16,
    crc: u32,
    comp_size: u32,
    uncomp_size: u32,
    ext_attr: u32,
    offset: u32,
}

fn write_zip_raw(path: &Path, items: &[(&str, bool, &[u8], bool)]) -> Result<(), ReleaseError> {
    let mut out = File::create(path)?;
    let mut records = Vec::with_capacity(items.len());
    let mut cursor: u64 = 0;
    for &(name, is_dir, data, exec) in items {
        let name_bytes = name.as_bytes();
        let flags: u16 = if name.is_ascii() { 0 } else { 1 << 11 };
        let (method, compressed) = if is_dir {
            (0_u16, Vec::new())
        } else {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data)?;
            (8_u16, enc.finish()?)
        };
        let crc = crc32fast::hash(data);
        let comp_len = u32::try_from(compressed.len())
            .map_err(|_| ReleaseError("archive entry exceeds 4 GiB ZIP limit".to_owned()))?;
        let uncomp_len = u32::try_from(data.len())
            .map_err(|_| ReleaseError("archive entry exceeds 4 GiB ZIP limit".to_owned()))?;
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| ReleaseError("archive entry name too long".to_owned()))?;
        let offset = u32::try_from(cursor)
            .map_err(|_| ReleaseError("archive exceeds 4 GiB ZIP limit".to_owned()))?;
        let mut lfh = [0_u8; 30];
        lfh[0..4].copy_from_slice(&0x0403_4b50_u32.to_le_bytes());
        lfh[4..6].copy_from_slice(&20_u16.to_le_bytes());
        lfh[6..8].copy_from_slice(&flags.to_le_bytes());
        lfh[8..10].copy_from_slice(&method.to_le_bytes());
        lfh[12..14].copy_from_slice(&0x0021_u16.to_le_bytes());
        lfh[14..18].copy_from_slice(&crc.to_le_bytes());
        lfh[18..22].copy_from_slice(&comp_len.to_le_bytes());
        lfh[22..26].copy_from_slice(&uncomp_len.to_le_bytes());
        lfh[26..28].copy_from_slice(&name_len.to_le_bytes());
        out.write_all(&lfh)?;
        out.write_all(name_bytes)?;
        out.write_all(&compressed)?;
        cursor += 30 + u64::from(name_len) + u64::from(comp_len);
        let mode: u32 = if is_dir {
            0o040_755
        } else if exec {
            0o100_755
        } else {
            0o100_644
        };
        records.push(CdRecord {
            name: name_bytes.to_vec(),
            flags,
            method,
            crc,
            comp_size: comp_len,
            uncomp_size: uncomp_len,
            ext_attr: mode << 16,
            offset,
        });
    }
    let cd_offset = u32::try_from(cursor)
        .map_err(|_| ReleaseError("archive exceeds 4 GiB ZIP limit".to_owned()))?;
    let mut cd_size: u32 = 0;
    for rec in &records {
        let mut cdh = [0_u8; 46];
        let name_len = rec.name.len() as u16;
        cdh[0..4].copy_from_slice(&0x0201_4b50_u32.to_le_bytes());
        cdh[4..6].copy_from_slice(&((3_u16 << 8) | 20).to_le_bytes());
        cdh[6..8].copy_from_slice(&20_u16.to_le_bytes());
        cdh[8..10].copy_from_slice(&rec.flags.to_le_bytes());
        cdh[10..12].copy_from_slice(&rec.method.to_le_bytes());
        cdh[14..16].copy_from_slice(&0x0021_u16.to_le_bytes());
        cdh[16..20].copy_from_slice(&rec.crc.to_le_bytes());
        cdh[20..24].copy_from_slice(&rec.comp_size.to_le_bytes());
        cdh[24..28].copy_from_slice(&rec.uncomp_size.to_le_bytes());
        cdh[28..30].copy_from_slice(&name_len.to_le_bytes());
        cdh[38..42].copy_from_slice(&rec.ext_attr.to_le_bytes());
        cdh[42..46].copy_from_slice(&rec.offset.to_le_bytes());
        out.write_all(&cdh)?;
        out.write_all(&rec.name)?;
        cd_size += 46 + u32::from(name_len);
    }
    let count = u16::try_from(records.len())
        .map_err(|_| ReleaseError("too many entries in ZIP".to_owned()))?;
    let mut eocd = [0_u8; 22];
    eocd[0..4].copy_from_slice(&0x0605_4b50_u32.to_le_bytes());
    eocd[8..10].copy_from_slice(&count.to_le_bytes());
    eocd[10..12].copy_from_slice(&count.to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
    out.write_all(&eocd)?;
    Ok(())
}

struct ZipEntryMeta {
    name: String,
    method: u16,
    crc: u32,
    comp_size: u64,
    uncomp_size: u64,
    ext_attr: u32,
    local_offset: u64,
    is_dir: bool,
}

fn parse_zip_directory(file: &mut File) -> Result<Vec<ZipEntryMeta>, ReleaseError> {
    let file_len = file.seek(SeekFrom::End(0))?;
    let tail_len = file_len.min(65_557) as usize;
    file.seek(SeekFrom::Start(file_len - tail_len as u64))?;
    let mut tail = vec![0_u8; tail_len];
    file.read_exact(&mut tail)?;
    let eocd_rel = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&pos| {
            tail[pos..pos + 4] == 0x0605_4b50_u32.to_le_bytes()
                && pos + 22 + usize::from(read_u16_le(&tail[pos + 20..pos + 22])) == tail.len()
        })
        .ok_or_else(|| ReleaseError("not a ZIP archive (missing EOCD)".to_owned()))?;
    let eocd = &tail[eocd_rel..];
    let mut cd_size = u64::from(read_u32_le(&eocd[12..16]));
    let mut cd_offset = u64::from(read_u32_le(&eocd[16..20]));
    if (cd_offset == u64::from(u32::MAX) || cd_size == u64::from(u32::MAX)) && eocd_rel >= 20 {
        let loc = &tail[eocd_rel - 20..eocd_rel];
        if read_u32_le(&loc[0..4]) == 0x0706_4b50 {
            let z64_off = read_u64_le(&loc[8..16]);
            file.seek(SeekFrom::Start(z64_off))?;
            let mut z64 = [0_u8; 56];
            file.read_exact(&mut z64)?;
            if read_u32_le(&z64[0..4]) == 0x0606_4b50 {
                cd_size = read_u64_le(&z64[40..48]);
                cd_offset = read_u64_le(&z64[48..56]);
            }
        }
    }
    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd_bytes = vec![0_u8; cd_size as usize];
    file.read_exact(&mut cd_bytes)?;
    let mut pos = 0_usize;
    let mut out = Vec::new();
    while pos + 46 <= cd_bytes.len() {
        let hdr = &cd_bytes[pos..];
        if read_u32_le(&hdr[0..4]) != 0x0201_4b50 {
            return Err(ReleaseError(
                "invalid ZIP central directory entry".to_owned(),
            ));
        }
        let method = read_u16_le(&hdr[10..12]);
        let crc = read_u32_le(&hdr[16..20]);
        let mut comp_size = u64::from(read_u32_le(&hdr[20..24]));
        let mut uncomp_size = u64::from(read_u32_le(&hdr[24..28]));
        let name_len = usize::from(read_u16_le(&hdr[28..30]));
        let extra_len = usize::from(read_u16_le(&hdr[30..32]));
        let comment_len = usize::from(read_u16_le(&hdr[32..34]));
        let ext_attr = read_u32_le(&hdr[38..42]);
        let mut local_offset = u64::from(read_u32_le(&hdr[42..46]));
        let end = pos + 46 + name_len + extra_len + comment_len;
        if end > cd_bytes.len() {
            return Err(ReleaseError(
                "truncated ZIP central directory record".to_owned(),
            ));
        }
        let name = String::from_utf8_lossy(&cd_bytes[pos + 46..pos + 46 + name_len]).into_owned();
        let extra = &cd_bytes[pos + 46 + name_len..pos + 46 + name_len + extra_len];
        apply_zip64_extra(extra, &mut uncomp_size, &mut comp_size, &mut local_offset);
        let is_dir = name.ends_with('/');
        out.push(ZipEntryMeta {
            name,
            method,
            crc,
            comp_size,
            uncomp_size,
            ext_attr,
            local_offset,
            is_dir,
        });
        pos = end;
    }
    Ok(out)
}

fn apply_zip64_extra(extra: &[u8], uncomp: &mut u64, comp: &mut u64, offset: &mut u64) {
    let mut p = 0;
    while p + 4 <= extra.len() {
        let id = read_u16_le(&extra[p..p + 2]);
        let size = usize::from(read_u16_le(&extra[p + 2..p + 4]));
        p += 4;
        if p + size > extra.len() {
            break;
        }
        if id == 0x0001 {
            let mut ep = p;
            if *uncomp == u64::from(u32::MAX) && ep + 8 <= p + size {
                *uncomp = read_u64_le(&extra[ep..ep + 8]);
                ep += 8;
            }
            if *comp == u64::from(u32::MAX) && ep + 8 <= p + size {
                *comp = read_u64_le(&extra[ep..ep + 8]);
                ep += 8;
            }
            if *offset == u64::from(u32::MAX) && ep + 8 <= p + size {
                *offset = read_u64_le(&extra[ep..ep + 8]);
            }
            break;
        }
        p += size;
    }
}

fn read_zip_entry_bytes(file: &mut File, entry: &ZipEntryMeta) -> Result<Vec<u8>, ReleaseError> {
    file.seek(SeekFrom::Start(entry.local_offset))?;
    let mut lfh = [0_u8; 30];
    file.read_exact(&mut lfh)?;
    if read_u32_le(&lfh[0..4]) != 0x0403_4b50 {
        return Err(ReleaseError(format!(
            "invalid local header for {}",
            entry.name
        )));
    }
    let name_len = u64::from(read_u16_le(&lfh[26..28]));
    let extra_len = u64::from(read_u16_le(&lfh[28..30]));
    file.seek(SeekFrom::Start(
        entry.local_offset + 30 + name_len + extra_len,
    ))?;
    let mut comp = vec![0_u8; entry.comp_size as usize];
    file.read_exact(&mut comp)?;
    let raw = match entry.method {
        0 => comp,
        8 => {
            let mut dec = DeflateDecoder::new(comp.as_slice());
            let mut buf = Vec::with_capacity(entry.uncomp_size as usize);
            dec.read_to_end(&mut buf)?;
            buf
        }
        other => {
            return Err(ReleaseError(format!(
                "unsupported ZIP method {other} for {}",
                entry.name
            )));
        }
    };
    if crc32fast::hash(&raw) != entry.crc {
        return Err(ReleaseError(format!(
            "CRC mismatch extracting {}",
            entry.name
        )));
    }
    Ok(raw)
}

/// Read one entry's raw bytes from a ZIP archive.
pub fn read_zip_entry(archive: &Path, entry_name: &str) -> Result<Vec<u8>, ReleaseError> {
    let mut file = File::open(archive)?;
    let entries = parse_zip_directory(&mut file)?;
    let found = entries
        .into_iter()
        .find(|e| e.name == entry_name)
        .ok_or_else(|| ReleaseError(format!("{} missing {entry_name}", archive.display())))?;
    read_zip_entry_bytes(&mut file, &found)
}

/// Return non-directory entry names inside a ZIP archive.
pub fn zip_file_names(archive: &Path) -> Result<Vec<String>, ReleaseError> {
    let mut file = File::open(archive)?;
    Ok(parse_zip_directory(&mut file)?
        .into_iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.name)
        .collect())
}

/// Return `{entry_path: is_executable}` for every file in a `.tar.gz` or `.zip` archive.
pub fn archive_files(archive: &Path) -> Result<BTreeMap<String, bool>, ReleaseError> {
    let mut out = BTreeMap::new();
    let is_tgz = archive
        .file_name()
        .is_some_and(|n| n.to_string_lossy().ends_with(".tar.gz"));
    if is_tgz {
        read_tar_gz(archive, |name, mode, is_dir, _| {
            if !is_dir {
                out.insert(name.to_owned(), (mode & 0o100) != 0);
            }
            Ok(())
        })?;
    } else {
        let mut file = File::open(archive)?;
        for entry in parse_zip_directory(&mut file)? {
            if !entry.is_dir {
                out.insert(entry.name, ((entry.ext_attr >> 16) & 0o100) != 0);
            }
        }
    }
    Ok(out)
}

/// Extract a `.tar.gz` or `.zip` archive into `into`.
pub fn extract_zip(archive: &Path, into: &Path) -> Result<Vec<PathBuf>, ReleaseError> {
    fs::create_dir_all(into)?;
    let mut file = File::open(archive)?;
    let entries = parse_zip_directory(&mut file)?;
    let mut extracted = Vec::new();
    for entry in &entries {
        let rel = validate_relative_path(&entry.name)?;
        let target = into.join(rel);
        if entry.is_dir {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = read_zip_entry_bytes(&mut file, entry)?;
        fs::write(&target, raw)?;
        if ((entry.ext_attr >> 16) & 0o100) != 0 {
            crate::set_executable(&target, true)?;
        }
        extracted.push(target);
    }
    Ok(extracted)
}

/// Extract a release archive (`.tar.gz` or `.zip`, using `ditto` on macOS) into `into`.
pub fn unpack(archive: &Path, into: &Path) -> Result<(), ReleaseError> {
    unpack_with(
        archive,
        into,
        !host_is_linux() && cfg!(target_os = "macos"),
        &mut system_run,
    )
}

pub fn unpack_with(
    archive: &Path,
    into: &Path,
    use_ditto: bool,
    runner: Runner<'_>,
) -> Result<(), ReleaseError> {
    let is_tgz = archive
        .file_name()
        .is_some_and(|n| n.to_string_lossy().ends_with(".tar.gz"));
    if is_tgz {
        fs::create_dir_all(into)?;
        let mut seen_dirs = BTreeSet::new();
        read_tar_gz(archive, |name, mode, is_dir, data| {
            let rel = validate_relative_path(name)?;
            let target = into.join(rel);
            if is_dir {
                if seen_dirs.insert(target.clone()) {
                    fs::create_dir_all(&target)?;
                }
                return Ok(());
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, data)?;
            crate::set_executable(&target, (mode & 0o100) != 0)?;
            Ok(())
        })?;
    } else if use_ditto {
        let spec = crate::CmdSpec::new(
            "ditto",
            [
                "-x",
                "-k",
                archive.to_string_lossy().as_ref(),
                into.to_string_lossy().as_ref(),
            ],
        );
        runner(&spec)?;
    } else {
        extract_zip(archive, into)?;
    }
    Ok(())
}

/// Read an entry's bytes from a `.tar.gz` archive (used by archive tests).
pub fn read_tar_gz_entry(archive: &Path, entry_name: &str) -> Result<Vec<u8>, ReleaseError> {
    let mut found = None;
    read_tar_gz(archive, |name, _, is_dir, data| {
        if !is_dir && name == entry_name {
            found = Some(data.to_vec());
        }
        Ok(())
    })?;
    found.ok_or_else(|| ReleaseError(format!("{} missing {entry_name}", archive.display())))
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
