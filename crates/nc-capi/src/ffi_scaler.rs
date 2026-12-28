//! The `extern "C"` functions that give a region of a picture at a wanted size
//! (`nc_scaler_*`, and `nc_decoder_picture_colour`), declared in
//! `include/nanocodec.h`: a layer over [`nc_decoder::RegionScaler`] that turns
//! pointers into views and nothing else. Panics are caught ([`guarded`]).

#![allow(
    unsafe_code,
    reason = "the C ABI: raw pointers from the caller (CLAUDE.md allows unsafe in nc-capi)"
)]

use nc_common::{ChromaFormat, ColourDescription, ColourInfo, PlaneIndex};
use nc_decoder::{
    PlaneViewMut, Region, RegionScaler, RgbLayout, RgbMut, ScaleError, ShownFrame, ShownPicture,
};

use crate::ffi::{NcDecoder, NcPicture, NcStatus, guarded, latched, plane, plane_bytes, slice_mut};

/// `nc_rgb_layout`: three bytes a pixel.
pub const NC_RGB: u32 = 0;
/// `nc_rgb_layout`: with an opaque alpha.
pub const NC_RGBA: u32 = 1;

/// A code point that says nothing (CICP: 2, "unspecified").
const UNSPECIFIED: u8 = 2;

/// `nc_colour`: what a stream signals.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NcColour {
    /// `colour_primaries`.
    pub primaries: u8,
    /// `transfer_characteristics`.
    pub transfer: u8,
    /// `matrix_coefficients`.
    pub matrix: u8,
    /// Whether samples use 0..=255.
    pub full_range: u8,
}

impl From<ColourInfo> for NcColour {
    fn from(colour: ColourInfo) -> Self {
        let description = colour.description.unwrap_or(ColourDescription {
            primaries: UNSPECIFIED,
            transfer: UNSPECIFIED,
            matrix: UNSPECIFIED,
        });
        Self {
            primaries: description.primaries,
            transfer: description.transfer,
            matrix: description.matrix,
            full_range: u8::from(colour.full_range),
        }
    }
}

impl From<NcColour> for ColourInfo {
    fn from(colour: NcColour) -> Self {
        Self {
            description: Some(ColourDescription {
                primaries: colour.primaries,
                transfer: colour.transfer,
                matrix: colour.matrix,
            }),
            full_range: colour.full_range != 0,
        }
    }
}

/// `nc_region`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NcRegion {
    /// First column.
    pub x: u32,
    /// First row.
    pub y: u32,
    /// Columns.
    pub width: u32,
    /// Rows.
    pub height: u32,
}

/// `nc_scaler`: opaque to C.
#[derive(Debug)]
pub struct NcScaler {
    scaler: RegionScaler,
    /// A call panicked ([`latched`]).
    failed: bool,
}

impl From<ScaleError> for NcStatus {
    fn from(error: ScaleError) -> Self {
        match error {
            ScaleError::Matrix => Self::Config,
            _ => Self::Frame,
        }
    }
}

/// The colour the stream of `*picture`, one of the decoder's since its last decode
/// call, signals; `NC_ERROR_FRAME` for any other picture.
///
/// # Safety
///
/// Each pointer must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_decoder_picture_colour(
    decoder: *const NcDecoder,
    picture: *const NcPicture,
    colour: *mut NcColour,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees each is null or valid.
        let (Some(decoder), Some(picture), Some(colour)) =
            (unsafe { (decoder.as_ref(), picture.as_ref(), colour.as_mut()) })
        else {
            return NcStatus::InvalidArgument;
        };
        match decoder.receiver.colour_of(picture.index) {
            Some(signalled) => {
                *colour = signalled.into();
                NcStatus::Ok
            }
            None => NcStatus::Frame,
        }
    })
}

/// Create a scaler; release it with [`nc_scaler_destroy`].
///
/// # Safety
///
/// `out` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_scaler_create(out: *mut *mut NcScaler) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees `out` is null or valid.
        let Some(out) = (unsafe { out.as_mut() }) else {
            return NcStatus::InvalidArgument;
        };
        *out = Box::into_raw(Box::new(NcScaler {
            scaler: RegionScaler::new(),
            failed: false,
        }));
        NcStatus::Ok
    })
}

/// Destroy a scaler (null is ignored).
///
/// # Safety
///
/// `scaler` must come from [`nc_scaler_create`] and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_scaler_destroy(scaler: *mut NcScaler) {
    if !scaler.is_null() {
        // SAFETY: created by `Box::into_raw` in `nc_scaler_create`, and the
        // caller hands back ownership.
        drop(unsafe { Box::from_raw(scaler) });
    }
}

/// `region` (null: all) of `picture` as I420 of `width` x `height` pixels.
///
/// # Safety
///
/// `scaler`, `picture`, `region`, `planes` and `strides` must be null or valid,
/// the picture's planes cover its size, and the three output planes
/// `(rows - 1) * stride + columns` bytes, without overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_scaler_i420(
    scaler: *mut NcScaler,
    picture: *const NcPicture,
    region: *const NcRegion,
    width: u32,
    height: u32,
    planes: *const [*mut u8; 3],
    strides: *const [usize; 3],
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees each is null or valid.
        let (Some(scaler), Some(picture), Some(planes), Some(strides)) = (unsafe {
            (
                scaler.as_mut(),
                picture.as_ref(),
                planes.as_ref(),
                strides.as_ref(),
            )
        }) else {
            return NcStatus::InvalidArgument;
        };
        // SAFETY: as above.
        let region = unsafe { region.as_ref() };
        // SAFETY: the caller guarantees the picture's planes cover its size.
        let Some(shown) = (unsafe { shown(picture) }) else {
            return NcStatus::InvalidArgument;
        };
        if planes.iter().any(|plane| plane.is_null()) {
            return NcStatus::InvalidArgument;
        }
        let output = (width as usize, height as usize);
        // SAFETY: the caller guarantees the planes cover the output, apart.
        let target = |plane: PlaneIndex| unsafe {
            let (columns, rows) = plane.size_in(output);
            plane_mut(
                planes[plane as usize],
                strides[plane as usize],
                columns,
                rows,
            )
        };
        let (Some(y), Some(cb), Some(cr)) = (
            target(PlaneIndex::Y),
            target(PlaneIndex::U),
            target(PlaneIndex::V),
        ) else {
            return NcStatus::Frame;
        };
        let region = region_of(region, &shown);
        latched(
            scaler,
            |s| &mut s.failed,
            |s| status(s.scaler.to_i420(&shown, region, [y, cb, cr])),
        )
    })
}

/// `region` (null: all) of `picture`, whose stream signals `colour` (null:
/// nothing), as `width` x `height` pixels of `layout` (`nc_rgb_layout`).
///
/// # Safety
///
/// `scaler`, `picture`, `colour` and `region` must be null or valid, the
/// picture's planes cover its size, and `pixels` be null or cover
/// `(height - 1) * stride` bytes and a row.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_scaler_rgb(
    scaler: *mut NcScaler,
    picture: *const NcPicture,
    colour: *const NcColour,
    region: *const NcRegion,
    width: u32,
    height: u32,
    layout: u32,
    pixels: *mut u8,
    stride: usize,
) -> NcStatus {
    guarded(|| {
        // SAFETY: the caller guarantees each is null or valid.
        let (Some(scaler), Some(picture)) = (unsafe { (scaler.as_mut(), picture.as_ref()) }) else {
            return NcStatus::InvalidArgument;
        };
        // SAFETY: as above.
        let (colour, region) = unsafe { (colour.as_ref(), region.as_ref()) };
        let layout = match layout {
            NC_RGB => RgbLayout::Rgb,
            NC_RGBA => RgbLayout::Rgba,
            _ => return NcStatus::InvalidArgument,
        };
        // SAFETY: the caller guarantees the picture's planes cover its size.
        let Some(shown) = (unsafe { shown(picture) }) else {
            return NcStatus::InvalidArgument;
        };
        if pixels.is_null() {
            return NcStatus::InvalidArgument;
        }
        let (width, height) = (width as usize, height as usize);
        // SAFETY: the caller guarantees `pixels` covers the output.
        let Some(data) = plane_bytes(stride, width * layout.pixel_bytes(), height)
            .and_then(|bytes| unsafe { slice_mut(pixels, bytes) })
        else {
            return NcStatus::Frame;
        };
        let out = RgbMut {
            data,
            stride,
            width,
            height,
            layout,
        };
        let colour = colour.map_or_else(ColourInfo::default, |&colour| colour.into());
        let region = region_of(region, &shown);
        latched(
            scaler,
            |s| &mut s.failed,
            |s| status(s.scaler.to_rgb(&shown, colour, region, out)),
        )
    })
}

fn status(result: Result<(), ScaleError>) -> NcStatus {
    result.map_or_else(NcStatus::from, |()| NcStatus::Ok)
}

fn region_of(region: Option<&NcRegion>, shown: &ShownFrame<'_>) -> Region {
    region.map_or(Region::whole(shown.size()), |region| Region {
        x: region.x as usize,
        y: region.y as usize,
        width: region.width as usize,
        height: region.height as usize,
    })
}

/// The picture's samples; `None` for a null plane or a stride below its width.
///
/// # Safety
///
/// The picture's planes must be null or cover its size.
unsafe fn shown<'a>(picture: &NcPicture) -> Option<ShownFrame<'a>> {
    let size = (picture.width as usize, picture.height as usize);
    let view = |index: PlaneIndex| {
        let (width, height) = index.size_in(size);
        // SAFETY: the caller guarantees the planes cover the picture's size.
        unsafe {
            plane(
                picture.planes[index as usize],
                picture.strides[index as usize],
                width,
                height,
            )
        }
    };
    let planes = [
        view(PlaneIndex::Y)?,
        view(PlaneIndex::U)?,
        view(PlaneIndex::V)?,
    ];
    ShownPicture::from_planes(planes, ChromaFormat::Yuv420).map(ShownFrame::Eight)
}

/// A writable plane; `None` when the geometry cannot be.
///
/// # Safety
///
/// `data` must cover `(height - 1) * stride + width` bytes and not be read or
/// written otherwise while the view lives.
unsafe fn plane_mut<'a>(
    data: *mut u8,
    stride: usize,
    width: usize,
    height: usize,
) -> Option<PlaneViewMut<'a>> {
    // SAFETY: covered by the caller's guarantee.
    let bytes = unsafe { slice_mut(data, plane_bytes(stride, width, height)?) }?;
    PlaneViewMut::new(bytes, stride, width, height)
}
