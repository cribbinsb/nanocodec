//! The `extern "C"` functions that tell facts about a packet from its headers,
//! declared in `include/nanocodec.h` (`nc_packet_parser_*`): a layer over
//! [`nc_decoder::PacketParser`] that checks pointers and nothing else. Panics
//! are caught ([`guarded`]).

#![allow(
    unsafe_code,
    reason = "the C ABI: raw pointers from the caller (CLAUDE.md allows unsafe in nc-capi)"
)]

use nc_decoder::{Droppable, PacketInfo, PacketParser, Start};

use crate::ffi::{NcStatus, codec_from, guarded, latched, slice};

/// `nc_start`.
pub const NC_START_NO: u32 = 0;
/// `nc_start`: decoding can begin here.
pub const NC_START_KEY: u32 = 1;
/// `nc_start`: as [`NC_START_KEY`], but for pictures shown earlier.
pub const NC_START_OPEN_GOP: u32 = 2;
/// `nc_start`: the headers cannot be read yet.
pub const NC_START_UNKNOWN: u32 = 3;

/// `nc_droppable`.
pub const NC_DROPPABLE_NO: u32 = 0;
/// `nc_droppable`: no later packet needs it.
pub const NC_DROPPABLE_YES: u32 = 1;
/// `nc_droppable`: the headers do not say.
pub const NC_DROPPABLE_UNKNOWN: u32 = 2;

/// `nc_packet_info`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NcPacketInfo {
    /// `nc_start`.
    pub start: u32,
    /// `nc_droppable`.
    pub droppable: u32,
    /// Size in pixels; 0 x 0: the headers do not say.
    pub width: u32,
    /// See `width`.
    pub height: u32,
}

impl From<PacketInfo> for NcPacketInfo {
    fn from(info: PacketInfo) -> Self {
        // Every codec codes its sides in at most 32 bits.
        let (width, height) = info.size.unwrap_or((0, 0));
        Self {
            start: match info.start {
                Start::No => NC_START_NO,
                Start::Key => NC_START_KEY,
                Start::OpenGop => NC_START_OPEN_GOP,
                Start::Unknown => NC_START_UNKNOWN,
            },
            droppable: match info.droppable {
                Droppable::No => NC_DROPPABLE_NO,
                Droppable::Yes => NC_DROPPABLE_YES,
                Droppable::Unknown => NC_DROPPABLE_UNKNOWN,
            },
            width: width as u32,
            height: height as u32,
        }
    }
}

/// `nc_packet_parser`.
#[derive(Debug)]
pub struct NcPacketParser {
    parser: PacketParser,
    /// A call panicked ([`latched`]).
    failed: bool,
}

/// Create a parser of `codec`'s packets, with the `config_size` bytes of its
/// configuration record at `config` (null: none, Annex B packets); release it
/// with [`nc_packet_parser_destroy`].
///
/// # Safety
///
/// `config` must be null or cover `config_size` bytes, and `out` be null or
/// valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_packet_parser_create(
    codec: u32,
    config: *const u8,
    config_size: usize,
    out: *mut *mut NcPacketParser,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees `out` is null or valid.
        let Some(out) = (unsafe { out.as_mut() }) else {
            return NcStatus::InvalidArgument;
        };
        let Some(codec) = codec_from(codec) else {
            return NcStatus::InvalidArgument;
        };
        let parser = if config.is_null() {
            PacketParser::new(codec)
        } else {
            // SAFETY: the caller guarantees `config` covers `config_size` bytes.
            let Some(config) = (unsafe { slice(config, config_size) }) else {
                return NcStatus::InvalidArgument;
            };
            PacketParser::with_config(codec, config)
        };
        match parser {
            Ok(parser) => {
                *out = Box::into_raw(Box::new(NcPacketParser {
                    parser,
                    failed: false,
                }));
                NcStatus::Ok
            }
            Err(_) => NcStatus::InvalidArgument,
        }
    })
}

/// Destroy a parser (null is ignored).
///
/// # Safety
///
/// `parser` must come from [`nc_packet_parser_create`] and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_packet_parser_destroy(parser: *mut NcPacketParser) {
    if !parser.is_null() {
        // SAFETY: created by `Box::into_raw` in `nc_packet_parser_create`, and
        // the caller hands back ownership.
        drop(unsafe { Box::from_raw(parser) });
    }
}

/// The facts about the packet of `size` bytes at `data`, into `*info`;
/// `NC_ERROR_FRAME` for a damaged one.
///
/// # Safety
///
/// `parser` and `info` must be null or valid, and `data` be null or cover
/// `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_packet_parser_parse(
    parser: *mut NcPacketParser,
    data: *const u8,
    size: usize,
    info: *mut NcPacketInfo,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees each is null or valid, and that `data`
        // covers `size` bytes.
        let (Some(parser), Some(info), Some(packet)) =
            (unsafe { (parser.as_mut(), info.as_mut(), slice(data, size)) })
        else {
            return NcStatus::InvalidArgument;
        };
        latched(
            parser,
            |p| &mut p.failed,
            |p| match p.parser.parse(packet) {
                Ok(facts) => {
                    *info = facts.into();
                    NcStatus::Ok
                }
                Err(_) => NcStatus::Frame,
            },
        )
    })
}
