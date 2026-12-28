//! What a stream's parameter sets, or the configuration record that holds
//! them, say about its pictures without decoding: [`StreamFacts`]. As with
//! [`crate::PacketInfo`], what they leave open is `None`, never a default.

use crate::{ChromaFormat, ColourDescription, ColourInfo};

/// `aspect_ratio_idc` of an explicit `sar_width` and `sar_height`.
pub const EXTENDED_SAR: u32 = 255;

/// The sample aspect ratios of `aspect_ratio_idc` 1 to 16 (ISO/IEC 23091-2
/// §8.6; H.264 Table E-1, H.265 Table E.1).
const ASPECT_RATIOS: [(u16, u16); 16] = [
    (1, 1),
    (12, 11),
    (10, 11),
    (16, 11),
    (40, 33),
    (24, 11),
    (20, 11),
    (32, 11),
    (80, 33),
    (18, 11),
    (15, 11),
    (64, 33),
    (160, 99),
    (4, 3),
    (3, 2),
    (2, 1),
];

/// The width and height of a pixel in proportion to each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelShape {
    /// Its width in units of the height's.
    pub width: u16,
    /// Its height.
    pub height: u16,
}

impl PixelShape {
    /// The shape of an `aspect_ratio_idc` below [`EXTENDED_SAR`]; `None` for 0
    /// (unspecified) and reserved ones.
    #[must_use]
    pub fn of_idc(idc: u32) -> Option<Self> {
        let &(width, height) = ASPECT_RATIOS.get(usize::try_from(idc).ok()?.checked_sub(1)?)?;
        Some(Self { width, height })
    }

    /// The shape of an explicit `sar_width` and `sar_height`, in which a 0
    /// means unspecified.
    #[must_use]
    pub fn explicit(width: u32, height: u32) -> Option<Self> {
        let side = |value| u16::try_from(value).ok().filter(|&side| side != 0);
        Some(Self {
            width: side(width)?,
            height: side(height)?,
        })
    }
}

/// How colour is sampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromaSampling {
    /// Luma alone (4:0:0).
    Monochrome,
    /// Luma and two chroma planes.
    Chroma(ChromaFormat),
}

impl From<Option<ChromaFormat>> for ChromaSampling {
    /// `None` is 4:0:0, as in parameter sets.
    fn from(format: Option<ChromaFormat>) -> Self {
        format.map_or(Self::Monochrome, Self::Chroma)
    }
}

/// The optional display fields of a parameter set (H.264, H.265 and H.266
/// `vui_parameters()`), `None` where they are absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DisplaySignal {
    /// Range and colour description.
    pub colour: Option<ColourInfo>,
    /// Sample aspect ratio.
    pub pixel_shape: Option<PixelShape>,
}

/// The plain facts about a stream's pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamFacts {
    /// Width and height in pixels, as the decoder gives pictures out.
    pub size: Option<(usize, usize)>,
    /// The shape of a pixel.
    pub pixel_shape: Option<PixelShape>,
    /// Whether samples use the full range (0 to 255 in 8 bits).
    pub full_range: Option<bool>,
    /// Primaries, transfer and matrix. In each the code point 2 also means
    /// "unspecified".
    pub colour: Option<ColourDescription>,
    /// Bits of a luma sample.
    pub bits: Option<u8>,
    /// How colour is sampled.
    pub chroma: Option<ChromaSampling>,
}

impl StreamFacts {
    /// These facts with those of `signal`.
    #[must_use]
    pub fn with_signal(self, signal: DisplaySignal) -> Self {
        Self {
            pixel_shape: signal.pixel_shape,
            full_range: signal.colour.map(|colour| colour.full_range),
            colour: signal.colour.and_then(|colour| colour.description),
            ..self
        }
    }

    /// Combine each fact of `self` and `other`.
    fn combine(self, other: Self, with: &impl Combine) -> Self {
        Self {
            size: with.of(self.size, other.size),
            pixel_shape: with.of(self.pixel_shape, other.pixel_shape),
            full_range: with.of(self.full_range, other.full_range),
            colour: with.of(self.colour, other.colour),
            bits: with.of(self.bits, other.bits),
            chroma: with.of(self.chroma, other.chroma),
        }
    }

    /// These facts, and from `other` those unknown here.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        self.combine(other, &FirstKnown)
    }

    /// What all of `sets`, a stream's parameter sets, agree on: any of them may
    /// be the one a picture uses.
    #[must_use]
    pub fn agreed(sets: impl IntoIterator<Item = Self>) -> Self {
        sets.into_iter()
            .reduce(|all, set| all.combine(set, &WhereEqual))
            .unwrap_or_default()
    }
}

/// How two answers to one question make one.
trait Combine {
    fn of<T: PartialEq>(&self, a: Option<T>, b: Option<T>) -> Option<T>;
}

struct FirstKnown;

impl Combine for FirstKnown {
    fn of<T: PartialEq>(&self, a: Option<T>, b: Option<T>) -> Option<T> {
        a.or(b)
    }
}

struct WhereEqual;

impl Combine for WhereEqual {
    fn of<T: PartialEq>(&self, a: Option<T>, b: Option<T>) -> Option<T> {
        a.filter(|a| b.as_ref() == Some(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unspecified_shapes_are_unknown() {
        let shape = |width, height| Some(PixelShape { width, height });
        assert_eq!(PixelShape::of_idc(0), None);
        assert_eq!(PixelShape::of_idc(1), shape(1, 1));
        assert_eq!(PixelShape::of_idc(16), shape(2, 1));
        assert_eq!(PixelShape::of_idc(17), None);
        assert_eq!(PixelShape::explicit(0, 5), None);
        assert_eq!(PixelShape::explicit(8, 9), shape(8, 9));
    }

    #[test]
    fn parameter_sets_that_differ_leave_the_question_open() {
        let of = |size, bits| StreamFacts {
            size: Some(size),
            bits: Some(bits),
            ..StreamFacts::default()
        };
        let agreed = StreamFacts::agreed([of((64, 48), 8), of((32, 24), 8)]);
        assert_eq!((agreed.size, agreed.bits), (None, Some(8)));
        assert_eq!(StreamFacts::agreed([]), StreamFacts::default());
        assert_eq!(agreed.or(of((16, 16), 10)), of((16, 16), 8));
    }
}
