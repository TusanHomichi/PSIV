//! Command-line parsing: flags into typed values, nothing matched by pattern.

use std::path::PathBuf;

/// `--ram-patch <frame>:<address>:<hex-bytes>`, as `oracle/host/ram_patch.c`
/// takes it: written into work RAM before `frame` runs.
#[derive(Debug, Clone)]
pub struct RamPatch {
    pub frame: u64,
    pub offset: usize,
    pub bytes: Vec<u8>,
}

impl RamPatch {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut parts = spec.split(':');
        let (Some(frame), Some(address), Some(hex), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!(
                "--ram-patch wants <frame>:<address>:<hex-bytes>, got {spec}"
            ));
        };
        let frame: u64 = frame
            .parse()
            .map_err(|e| format!("--ram-patch frame {frame}: {e}"))?;
        let address = u32::from_str_radix(address, 16)
            .map_err(|e| format!("--ram-patch address {address}: {e}"))?;
        if !(0xFF_0000..=0xFFFF_FFFF).contains(&address) || hex.is_empty() || hex.len() % 2 != 0 {
            return Err(format!(
                "--ram-patch {spec}: address outside work RAM or odd hex length"
            ));
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(&hex[i..i + 2], 16)
                    .map_err(|e| format!("--ram-patch bytes {hex}: {e}"))
            })
            .collect::<Result<Vec<u8>, String>>()?;
        Ok(Self {
            frame,
            offset: (address & 0xFFFF) as usize,
            bytes,
        })
    }
}

/// `<frame>:<path>`.
#[derive(Debug, Clone)]
pub struct FramePath {
    pub frame: u64,
    pub path: PathBuf,
}

impl FramePath {
    pub fn parse(flag: &str, spec: &str) -> Result<Self, String> {
        let (frame, path) = spec
            .split_once(':')
            .ok_or_else(|| format!("{flag} wants <frame>:<path>"))?;
        let frame = frame
            .parse()
            .map_err(|e| format!("{flag} frame {frame}: {e}"))?;
        Ok(Self {
            frame,
            path: PathBuf::from(path),
        })
    }
}

/// Flags as `(name, value)` pairs, with switches carrying no value.
pub struct Flags {
    pairs: Vec<(String, Option<String>)>,
}

const SWITCHES: &[&str] = &["--hv", "--no-capture"];

impl Flags {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut pairs = Vec::new();
        let mut args = args.peekable();
        while let Some(flag) = args.next() {
            if !flag.starts_with("--") {
                return Err(format!("unexpected argument {flag}"));
            }
            if SWITCHES.contains(&flag.as_str()) {
                pairs.push((flag, None));
            } else {
                let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
                pairs.push((flag, Some(value)));
            }
        }
        Ok(Self { pairs })
    }

    pub fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        self.pairs
            .iter()
            .filter(move |(n, _)| n == name)
            .filter_map(|(_, v)| v.as_deref())
    }

    pub fn one(&self, name: &str) -> Option<&str> {
        self.all(name).last()
    }

    pub fn required(&self, name: &str) -> Result<&str, String> {
        self.one(name).ok_or_else(|| format!("missing {name}"))
    }

    pub fn switch(&self, name: &str) -> bool {
        self.pairs.iter().any(|(n, v)| n == name && v.is_none())
    }

    pub fn check_known(&self, known: &[&str]) -> Result<(), String> {
        match self
            .pairs
            .iter()
            .find(|(n, _)| !known.contains(&n.as_str()))
        {
            Some((n, _)) => Err(format!("unknown flag {n}")),
            None => Ok(()),
        }
    }
}
