//! Checked data types and validators for certification recipes and pairs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::flags::{
    ORACLE_CORE, ORACLE_RAM_MAP, RESERVED_LAUNCH_ENV_KEYS, RETAIL_HEIGHT, RETAIL_WIDTH, ROM,
    STRIPPED_INHERITED_ENV_KEYS,
};

/// A non-empty comparison crop rectangle inside the retail 320x224 frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    /// Construct a region rectangle in retail pixels (`x, y, width, height`).
    #[must_use]
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Return `[x, y, width, height]`.
    #[must_use]
    pub const fn as_array(self) -> [u32; 4] {
        [self.x, self.y, self.width, self.height]
    }

    /// Check that the rectangle has positive area and lies within 320x224.
    pub fn validate(self) -> Result<(), String> {
        if self.width == 0 || self.height == 0 {
            return Err(format!(
                "comparison region {:?} must have positive width and height",
                self.as_array()
            ));
        }
        let right = self.x.checked_add(self.width).ok_or_else(|| {
            format!(
                "comparison region {:?} overflows x + width",
                self.as_array()
            )
        })?;
        let bottom = self.y.checked_add(self.height).ok_or_else(|| {
            format!(
                "comparison region {:?} overflows y + height",
                self.as_array()
            )
        })?;
        if right > RETAIL_WIDTH || bottom > RETAIL_HEIGHT {
            return Err(format!(
                "comparison region {:?} exceeds retail frame {}x{}",
                self.as_array(),
                RETAIL_WIDTH,
                RETAIL_HEIGHT
            ));
        }
        Ok(())
    }

    /// Format as `x,y,width,height` for `presentation-rmse --region`.
    #[must_use]
    pub fn cli_arg(self) -> String {
        format!("{},{},{},{}", self.x, self.y, self.width, self.height)
    }

    /// Serialize to `[x, y, width, height]`.
    #[must_use]
    pub fn to_json(self) -> Value {
        json!(self.as_array())
    }
}

/// A parsed oracle host `--ram-patch` specification (`frame:address:bytes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRamPatch {
    pub frame: u64,
    pub address: u32,
    pub bytes_hex: String,
}

/// Validate and parse `<frame>:<8-hex-address>:<even-hex-bytes>`.
pub fn parse_ram_patch(text: &str) -> Result<ParsedRamPatch, String> {
    let mut parts = text.split(':');
    let Some(frame_str) = parts.next() else {
        return Err(format!("malformed RAM patch {text:?}"));
    };
    let Some(addr_str) = parts.next() else {
        return Err(format!("malformed RAM patch {text:?}"));
    };
    let Some(bytes_str) = parts.next() else {
        return Err(format!("malformed RAM patch {text:?}"));
    };
    if parts.next().is_some() {
        return Err(format!("malformed RAM patch {text:?}: too many fields"));
    }
    if frame_str.is_empty()
        || frame_str.starts_with('0')
        || !frame_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("invalid RAM patch frame in {text:?}"));
    }
    let frame = frame_str
        .parse::<u64>()
        .map_err(|_| format!("invalid RAM patch frame in {text:?}"))?;
    if frame == 0 {
        return Err(format!("RAM patch frame must be positive in {text:?}"));
    }
    if addr_str.len() != 8
        || !addr_str
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
    {
        return Err(format!(
            "RAM patch address must be 8 uppercase hex digits in {text:?}"
        ));
    }
    let address = u32::from_str_radix(addr_str, 16)
        .map_err(|_| format!("invalid RAM patch address in {text:?}"))?;
    if bytes_str.is_empty()
        || !bytes_str.len().is_multiple_of(2)
        || !bytes_str
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
    {
        return Err(format!(
            "RAM patch payload must be non-empty even uppercase hex in {text:?}"
        ));
    }
    Ok(ParsedRamPatch {
        frame,
        address,
        bytes_hex: bytes_str.to_owned(),
    })
}

/// Return whether `text` is a canonical 64-character lowercase SHA-256 hex digest.
#[must_use]
pub const fn is_valid_sha256_hex(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return false;
    }
    let mut index = 0;
    while index < 64 {
        if !matches!(bytes[index], b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
        index += 1;
    }
    true
}

/// Reject any digest that is not 64 lowercase hexadecimal ASCII characters.
pub fn validate_sha256_hex(text: &str) -> Result<(), String> {
    if is_valid_sha256_hex(text) {
        Ok(())
    } else {
        Err(format!("expected 64 lowercase hex SHA-256, got {text:?}"))
    }
}

/// Validate a certification pair name for uniqueness and safe receipt filenames.
pub fn validate_pair_name(name: &str) -> Result<(), String> {
    let bytes = name.as_bytes();
    let Some(&first) = bytes.first() else {
        return Err("pair name must not be empty".to_owned());
    };
    let valid_first = matches!(first, b'a'..=b'z' | b'0'..=b'9');
    let valid_rest = bytes
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'));
    if valid_first && valid_rest {
        Ok(())
    } else {
        Err(format!(
            "pair name {name:?} must start with [a-z0-9] and contain only [a-z0-9_-]"
        ))
    }
}

/// Validate a pair's clone environment entries and normalize into sorted order.
pub fn validate_env_entries(entries: &[(&str, &str)]) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for &(key, value) in entries {
        validate_clone_env_entry(key, value)?;
        if map.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(format!("duplicate environment key {key:?}"));
        }
    }
    Ok(map)
}

/// Validate a single clone environment `(key, value)` pair.
pub fn validate_clone_env_entry(key: &str, value: &str) -> Result<(), String> {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return Err(format!("invalid environment key {key:?}"));
    }
    if value.contains('\0') {
        return Err(format!("environment value for {key:?} contains NUL"));
    }
    if STRIPPED_INHERITED_ENV_KEYS.contains(&key) || RESERVED_LAUNCH_ENV_KEYS.contains(&key) {
        return Err(format!(
            "clone environment must not set launch-reserved key {key:?}"
        ));
    }
    Ok(())
}

/// Extract the positive frame number from a `.../frame_<N>.png` path.
pub fn parse_oracle_frame_number(path: &str) -> Result<u64, String> {
    if !path.ends_with(".png") {
        return Err(format!("oracle frame {path:?} must end with .png"));
    }
    let stem = Path::new(path)
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or_else(|| format!("oracle frame {path:?} has no UTF-8 filename stem"))?;
    let digits = stem
        .strip_prefix("frame_")
        .ok_or_else(|| format!("oracle frame {path:?} must be named frame_<N>.png"))?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "oracle frame {path:?} must carry a positive integer frame number"
        ));
    }
    digits
        .parse::<u64>()
        .map_err(|_| format!("invalid frame number in {path:?}"))
}

/// Convert a sorted environment map into a JSON object without relying on
/// direct `serde` trait bounds.
pub(crate) fn env_to_json(env: &BTreeMap<String, String>) -> Value {
    let mut object = Map::new();
    for (key, value) in env {
        object.insert(key.clone(), Value::String(value.clone()));
    }
    Value::Object(object)
}

/// Convert a string slice into a JSON array of strings.
pub(crate) fn strings_to_json(values: &[&str]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|&item| Value::String(item.to_owned()))
            .collect(),
    )
}

/// Oracle regeneration recipe for one or more certified presentation pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipe<'a> {
    pub name: &'a str,
    pub tape: &'a str,
    pub patches: &'a [&'a str],
    pub frames: &'a [u64],
    pub region: Option<Region>,
}

impl Recipe<'_> {
    /// Validate tape prefix, frame ordering, RAM patches, and optional crop region.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("recipe name must not be empty".to_owned());
        }
        if !self.tape.starts_with("oracle/tapes/") || !self.tape.ends_with(".tape") {
            return Err(format!(
                "recipe {} tape {:?} must live under oracle/tapes/*.tape",
                self.name, self.tape
            ));
        }
        if self.frames.is_empty() {
            return Err(format!("recipe {} must name at least one frame", self.name));
        }
        let mut previous = 0;
        for &frame in self.frames {
            if frame <= previous {
                return Err(format!(
                    "recipe {} frames must be positive and strictly ascending",
                    self.name
                ));
            }
            previous = frame;
        }
        for &patch in self.patches {
            parse_ram_patch(patch)?;
        }
        if let Some(region) = self.region {
            region.validate()?;
        }
        Ok(())
    }

    /// Build the CLI arguments passed to the oracle host binary to dump this recipe's frames.
    pub fn regenerate_args(&self, out_dir: &Path) -> Result<Vec<String>, String> {
        self.validate()?;
        let out_dir_str = out_dir
            .to_str()
            .ok_or_else(|| "oracle output directory is not UTF-8".to_owned())?;
        let dump_frames = self
            .frames
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let mut args = vec![
            "--core".to_owned(),
            ORACLE_CORE.to_owned(),
            "--rom".to_owned(),
            ROM.to_owned(),
            "--map".to_owned(),
            ORACLE_RAM_MAP.to_owned(),
            "--tape".to_owned(),
            self.tape.to_owned(),
            "--out".to_owned(),
            "/dev/null".to_owned(),
            "--dump-frames".to_owned(),
            dump_frames,
            "--dump-frames-dir".to_owned(),
            out_dir_str.to_owned(),
        ];
        for &patch in self.patches {
            args.push("--ram-patch".to_owned());
            args.push(patch.to_owned());
        }
        Ok(args)
    }

    /// Serialize to the canonical JSON recipe shape matching `tools/certify.py`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("tape".into(), Value::String(self.tape.to_owned()));
        object.insert("patches".into(), strings_to_json(self.patches));
        object.insert(
            "frames".into(),
            Value::Array(self.frames.iter().copied().map(Value::from).collect()),
        );
        if let Some(region) = self.region {
            object.insert("region".into(), region.to_json());
        }
        Value::Object(object)
    }
}

/// One certified presentation pair: clone environment, capture tick, pinned
/// oracle frame path and SHA-256, and optional regeneration recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair<'a> {
    pub name: &'a str,
    pub env: &'a [(&'a str, &'a str)],
    pub tick: u64,
    pub oracle_frame: &'a str,
    pub oracle_sha256: &'a str,
    pub recipe: Option<&'a Recipe<'a>>,
}

impl Pair<'_> {
    /// Comparison crop region, or `None` when the whole 320x224 frame is certified.
    #[must_use]
    pub fn region(&self) -> Option<Region> {
        self.recipe.and_then(|recipe| recipe.region)
    }

    /// Normalized sorted clone environment map.
    pub fn env_map(&self) -> Result<BTreeMap<String, String>, String> {
        validate_env_entries(self.env)
    }

    /// Oracle frame number parsed from `self.oracle_frame`.
    pub fn oracle_frame_number(&self) -> Result<u64, String> {
        parse_oracle_frame_number(self.oracle_frame)
    }

    /// Validate pair name, positive tick, env keys, oracle path/digest, and recipe coverage.
    pub fn validate(&self) -> Result<(), String> {
        validate_pair_name(self.name)?;
        if self.tick == 0 {
            return Err(format!("pair {} tick must be positive", self.name));
        }
        validate_env_entries(self.env)?;
        let frame_number = self.oracle_frame_number()?;
        validate_sha256_hex(self.oracle_sha256)?;
        if let Some(recipe) = self.recipe {
            recipe.validate()?;
            if !recipe.frames.contains(&frame_number) {
                return Err(format!(
                    "pair {} frame {} is not listed in recipe {} frames {:?}",
                    self.name, frame_number, recipe.name, recipe.frames
                ));
            }
        }
        Ok(())
    }

    /// Serialize to canonical JSON for plan comparison and diagnostics.
    pub fn to_json(&self) -> Result<Value, String> {
        let env = self.env_map()?;
        let mut object = Map::new();
        object.insert("name".into(), Value::String(self.name.to_owned()));
        object.insert("env".into(), env_to_json(&env));
        object.insert("tick".into(), Value::from(self.tick));
        object.insert(
            "oracle_frame".into(),
            Value::String(self.oracle_frame.to_owned()),
        );
        object.insert(
            "oracle_sha256".into(),
            Value::String(self.oracle_sha256.to_owned()),
        );
        object.insert(
            "region".into(),
            self.region().map_or(Value::Null, Region::to_json),
        );
        object.insert(
            "recipe".into(),
            self.recipe.map_or(Value::Null, Recipe::to_json),
        );
        Ok(Value::Object(object))
    }
}

/// Validate a complete pair table: non-empty, unique names, and every pair valid.
pub fn validate_pairs(pairs: &[Pair<'_>]) -> Result<(), String> {
    if pairs.is_empty() {
        return Err("certification pair table must not be empty".to_owned());
    }
    let mut seen = BTreeSet::new();
    for pair in pairs {
        pair.validate()?;
        if !seen.insert(pair.name) {
            return Err(format!("duplicate certification pair {:?}", pair.name));
        }
    }
    Ok(())
}
