//! `oracle/ram_map.json`, so every differing work-RAM byte is named by the
//! field the disassembly gives it (or reported as unmapped).

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct RawMap {
    fields: Vec<RawField>,
}

#[derive(Debug, Deserialize)]
struct RawField {
    name: String,
    addr: String,
    size: u32,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    /// Offset into work RAM (`$FF0000`-relative) and width in bytes.
    pub offset: usize,
    pub size: usize,
}

pub struct RamMap {
    /// For each work-RAM offset, the indices of the fields covering it.
    covering: Vec<Vec<usize>>,
    pub fields: Vec<Field>,
}

impl RamMap {
    /// # Errors
    ///
    /// Malformed JSON, or an address that is not hex inside `$FF0000..`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: RawMap = serde_json::from_str(text).map_err(|e| format!("ram_map.json: {e}"))?;
        let mut covering = vec![Vec::new(); 0x1_0000];
        let mut fields = Vec::with_capacity(raw.fields.len());
        for field in raw.fields {
            let addr = u32::from_str_radix(&field.addr, 16).map_err(|e| {
                format!(
                    "ram_map.json field {}: address {}: {e}",
                    field.name, field.addr
                )
            })?;
            if addr < 0xFF_0000 {
                return Err(format!(
                    "ram_map.json field {} is outside work RAM",
                    field.name
                ));
            }
            let offset = (addr & 0xFFFF) as usize;
            let index = fields.len();
            let end = (offset + field.size as usize).min(0x1_0000);
            for covered in &mut covering[offset..end] {
                covered.push(index);
            }
            fields.push(Field {
                name: field.name,
                offset,
                size: field.size as usize,
            });
        }
        Ok(Self { covering, fields })
    }

    /// The field the map calls `name`.
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The fields covering `offset`, or empty when the map names none.
    pub fn fields_at(&self, offset: usize) -> impl Iterator<Item = &Field> {
        self.covering[offset].iter().map(|&i| &self.fields[i])
    }
}
