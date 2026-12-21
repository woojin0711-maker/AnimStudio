//! The binary FBX 7.4 container: a tree of named records, each with typed values and child records.
//! What the records mean is up to `fbx_exporter`.

use std::io::Write;

use flate2::{write::ZlibEncoder, Compression};

const VERSION: u32 = 7400;
/// Ends a list of child records.
const END_OF_LIST: [u8; 13] = [0; 13];
/// Readers check the footer against the creation time and file id, so the three always go together.
pub(super) const CREATION_TIME: &str = "1970-01-01 10:00:00:000";
pub(super) const FILE_ID: [u8; 16] =
    [0x28, 0xb3, 0x2a, 0xeb, 0xb6, 0x24, 0xcc, 0xc2, 0xbf, 0xc8, 0xb0, 0x2a, 0xa9, 0x2b, 0xfc, 0xf1];
const FOOTER_ID: [u8; 16] =
    [0xfa, 0xbc, 0xab, 0x09, 0xd0, 0xc8, 0xd4, 0x66, 0xb1, 0x76, 0xfb, 0x83, 0x1c, 0xf7, 0x26, 0x7e];
const FOOTER_END: [u8; 16] =
    [0xf8, 0x5a, 0x8c, 0x6a, 0xde, 0xf5, 0xd9, 0x7e, 0xec, 0xe9, 0x0c, 0xe3, 0x75, 0x8f, 0x29, 0x0b];

/// One record. The builder calls add a value each, in order.
pub(super) struct Node {
    pub name: &'static str,
    value_count: u32,
    /// The values as they stand in the file: a type letter and the bytes.
    values: Vec<u8>,
    children: Vec<Node>,
}

impl Node {
    pub fn new(name: &'static str) -> Self {
        Self { name, value_count: 0, values: Vec::new(), children: Vec::new() }
    }

    fn value(mut self, kind: u8, bytes: &[u8]) -> Self {
        self.value_count += 1;
        self.values.push(kind);
        self.values.extend_from_slice(bytes);
        self
    }

    pub fn bool(self, v: bool) -> Self {
        self.value(b'C', &[v as u8])
    }

    pub fn i32(self, v: i32) -> Self {
        self.value(b'I', &v.to_le_bytes())
    }

    pub fn i64(self, v: i64) -> Self {
        self.value(b'L', &v.to_le_bytes())
    }

    pub fn f64(self, v: f64) -> Self {
        self.value(b'D', &v.to_le_bytes())
    }

    pub fn str(self, v: &str) -> Self {
        self.sized(b'S', v.as_bytes())
    }

    pub fn bytes(self, v: &[u8]) -> Self {
        self.sized(b'R', v)
    }

    fn sized(self, kind: u8, v: &[u8]) -> Self {
        let mut node = self.value(kind, &(v.len() as u32).to_le_bytes());
        node.values.extend_from_slice(v);
        node
    }

    pub fn i32s(self, v: &[i32]) -> Self {
        self.array(b'i', v)
    }

    pub fn i64s(self, v: &[i64]) -> Self {
        self.array(b'l', v)
    }

    pub fn f32s(self, v: &[f32]) -> Self {
        self.array(b'f', v)
    }

    pub fn f64s(self, v: &[f64]) -> Self {
        self.array(b'd', v)
    }

    fn array<T: bytemuck::NoUninit>(self, kind: u8, v: &[T]) -> Self {
        let raw: &[u8] = bytemuck::cast_slice(v);
        let packed = (raw.len() > 128).then(|| {
            let mut z = ZlibEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::fast());
            z.write_all(raw).and_then(|_| z.finish()).expect("writing to memory")
        });
        let data = packed.as_deref().unwrap_or(raw);
        let head = [v.len() as u32, packed.is_some() as u32, data.len() as u32];
        let mut node = self.value(kind, bytemuck::cast_slice(&head));
        node.values.extend_from_slice(data);
        node
    }

    pub fn with(mut self, child: Node) -> Self {
        self.children.push(child);
        self
    }

    pub fn add(&mut self, child: Node) {
        self.children.push(child);
    }

    fn write(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&[0; 4]); // where the record ends, known below
        out.extend_from_slice(&self.value_count.to_le_bytes());
        out.extend_from_slice(&(self.values.len() as u32).to_le_bytes());
        out.push(self.name.len() as u8);
        out.extend_from_slice(self.name.as_bytes());
        out.extend_from_slice(&self.values);
        for child in &self.children {
            child.write(out);
        }
        // Autodesk's reader wants these two closed even when nothing is in them.
        let always = matches!(self.name, "AnimationStack" | "AnimationLayer");
        if !self.children.is_empty() || self.value_count == 0 || always {
            out.extend_from_slice(&END_OF_LIST);
        }
        let end = out.len() as u32;
        out[start..start + 4].copy_from_slice(&end.to_le_bytes());
    }
}

/// The whole file. `None` when it is past the 4 GB that version 7.4 can address.
pub(super) fn file_bytes(top: &[Node]) -> Option<Vec<u8>> {
    let mut out = b"Kaydara FBX Binary  \0\x1a\0".to_vec();
    out.extend_from_slice(&VERSION.to_le_bytes());
    for node in top {
        node.write(&mut out);
    }
    out.extend_from_slice(&END_OF_LIST);
    out.extend_from_slice(&FOOTER_ID);
    out.extend_from_slice(&[0; 4]);
    // Up to the next multiple of 16, and a whole 16 when already on one.
    out.resize((out.len() / 16 + 1) * 16, 0);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&[0; 120]);
    out.extend_from_slice(&FOOTER_END);
    (out.len() <= u32::MAX as usize).then_some(out)
}
