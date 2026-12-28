//! Box coding: sizes, big-endian fields and run-length tables (14496-12 §4.2).

use crate::error::{Result, invalid};

/// A box: size, `kind`, `body`.
pub(super) fn boxed(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len() + 8).expect("header boxes stay below 4 GiB");
    let mut out = size.to_be_bytes().to_vec();
    out.extend_from_slice(&kind);
    out.extend_from_slice(body);
    out
}

/// A full box: version, flags, then `body`.
pub(super) fn full_box(kind: [u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut head = (u32::from(version) << 24 | flags).to_be_bytes().to_vec();
    head.extend_from_slice(body);
    boxed(kind, &head)
}

/// `ftyp`; `av1` adds that codec's brand.
pub(super) fn file_type(av1: bool) -> Vec<u8> {
    let mut brands = Fields::default()
        .bytes(b"isom")
        .u32(0x200)
        .bytes(b"isom")
        .bytes(b"iso6")
        .bytes(b"mp41");
    if av1 {
        brands = brands.bytes(b"av01");
    }
    boxed(*b"ftyp", &brands.0)
}

/// The entry count and (count, value) entries of `values`.
pub(super) fn run_lengths(values: impl Iterator<Item = Result<u32>>) -> Result<Vec<u8>> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for value in values {
        let value = value?;
        match runs.last_mut() {
            Some((count, last)) if *last == value => *count += 1,
            _ => runs.push((1, value)),
        }
    }
    let count = Fields::default().u32(runs.len() as u32);
    let body = runs
        .into_iter()
        .fold(count, |body, (count, value)| body.u32(count).u32(value));
    Ok(body.0)
}

/// A sample's duration as the tables store it.
pub(super) fn duration(ticks: i64) -> Result<u32> {
    u32::try_from(ticks.max(0)).map_err(|_| invalid("sample duration"))
}

/// Big-endian fields appended in order.
#[derive(Default)]
pub(super) struct Fields(pub(super) Vec<u8>);

impl Fields {
    pub(super) fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }
    pub(super) fn u16(mut self, v: u16) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub(super) fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub(super) fn u64(mut self, v: u64) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub(super) fn bytes(mut self, v: &[u8]) -> Self {
        self.0.extend_from_slice(v);
        self
    }
    pub(super) fn matrix(self, matrix: [u32; 9]) -> Self {
        matrix.iter().fold(self, |f, &v| f.u32(v))
    }
}
