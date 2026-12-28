//! Regions of made-up pictures: which samples they hold, and what is refused.

use nc_common::{BitDepth, BitDepths, ColourDescription, Picture};

use super::*;

const SIZE: (usize, usize) = (161, 97);
const FORMATS: [ChromaFormat; 4] = [
    ChromaFormat::Yuv420,
    ChromaFormat::Yuv422,
    ChromaFormat::Yuv440,
    ChromaFormat::Yuv444,
];
const WHOLE: Region = Region::whole(SIZE);

/// A picture whose sample at luma position (x, y) of each plane is `value`.
fn picture<T: Sample>(
    format: ChromaFormat,
    value: impl Fn(PlaneIndex, usize, usize) -> i32,
) -> Picture<T> {
    let mut picture = Picture::<T>::with_format(SIZE.0, SIZE.1, format, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let (sx, sy) = format.plane_subsampling(plane);
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                *sample = T::from_i32(value(plane, x << sx, y << sy));
            }
        }
    }
    picture
}

fn noise(plane: PlaneIndex, x: usize, y: usize) -> i32 {
    (x * 37 + y * 101 + x * y * 7 + plane as usize * 50) as i32 % 256
}

/// Smooth in both directions: scaling keeps it.
fn ramp(plane: PlaneIndex, x: usize, y: usize) -> i32 {
    match plane {
        PlaneIndex::Y => 20 + x as i32 + y as i32 / 2,
        PlaneIndex::U => 60 + x as i32 / 2,
        PlaneIndex::V => 200 - y as i32,
    }
}

/// The region as I420, in planes whose rows are apart.
fn i420(frame: &ShownFrame<'_>, region: Region, output: (usize, usize)) -> [Vec<Vec<u8>>; 3] {
    const GAP: usize = 5;
    const UNTOUCHED: u8 = 0xa5;
    let sizes = PlaneIndex::ALL.map(|plane| plane.size_in(output));
    let mut data = sizes.map(|(w, h)| vec![UNTOUCHED; (w + GAP) * h]);
    let mut memory = data.iter_mut().zip(sizes);
    let planes = std::array::from_fn(|_| {
        let (data, (w, h)) = memory.next().unwrap();
        PlaneViewMut::new(data, w + GAP, w, h).unwrap()
    });
    RegionScaler::new().to_i420(frame, region, planes).unwrap();
    let mut planes = data.into_iter().zip(sizes).map(|(data, (w, _))| {
        data.chunks(w + GAP)
            .map(|row| {
                assert!(
                    row[w..].iter().all(|&b| b == UNTOUCHED),
                    "written past a row"
                );
                row[..w].to_vec()
            })
            .collect()
    });
    std::array::from_fn(|_| planes.next().unwrap())
}

fn rgb(
    frame: &ShownFrame<'_>,
    colour: ColourInfo,
    region: Region,
    (width, height): (usize, usize),
    layout: RgbLayout,
) -> Vec<u8> {
    let stride = width * layout.pixel_bytes();
    let mut data = vec![0; stride * height];
    let out = RgbMut {
        data: &mut data,
        stride,
        width,
        height,
        layout,
    };
    RegionScaler::new()
        .to_rgb(frame, colour, region, out)
        .unwrap();
    data
}

#[test]
fn a_region_at_its_own_size_is_the_pictures_samples() {
    let picture = picture::<u8>(ChromaFormat::Yuv420, noise);
    let shown = ShownPicture::whole(&picture);
    let frame = ShownFrame::Eight(shown);
    for region in [
        WHOLE,
        Region {
            x: 10,
            y: 6,
            width: 33,
            height: 21,
        },
        Region {
            x: 160,
            y: 96,
            width: 1,
            height: 1,
        },
    ] {
        let got = i420(&frame, region, (region.width, region.height));
        for plane in PlaneIndex::ALL {
            let shift = usize::from(plane.is_subsampled());
            let (w, h) = plane.size_in((region.width, region.height));
            let want = shown
                .plane(plane)
                .sub_view(region.x >> shift, region.y >> shift, w, h)
                .unwrap();
            assert!(
                want.rows()
                    .eq(got[plane as usize].iter().map(Vec::as_slice))
            );
        }
    }
}

#[test]
fn every_format_position_and_size_keeps_a_ramp_in_place() {
    // Odd positions and sizes, larger and smaller: each output sample is that of
    // the place its centre falls on.
    for format in FORMATS {
        let picture = picture::<u8>(format, ramp);
        let frame = ShownFrame::Eight(ShownPicture::whole(&picture));
        for (region, output) in [
            (
                Region {
                    x: 31,
                    y: 17,
                    width: 80,
                    height: 60,
                },
                (40, 30),
            ),
            (
                Region {
                    x: 31,
                    y: 17,
                    width: 81,
                    height: 61,
                },
                (41, 27),
            ),
            (
                Region {
                    x: 30,
                    y: 18,
                    width: 51,
                    height: 33,
                },
                (77, 99),
            ),
            (
                Region {
                    x: 33,
                    y: 21,
                    width: 64,
                    height: 40,
                },
                (64, 40),
            ),
        ] {
            let got = i420(&frame, region, output);
            for plane in PlaneIndex::ALL {
                let step = 1 << usize::from(plane.is_subsampled());
                let (sx, sy) = format.plane_subsampling(plane);
                for (y, row) in got[plane as usize].iter().enumerate() {
                    for (x, &sample) in row.iter().enumerate() {
                        // Centre of the output sample, in luma positions, and the
                        // decoded chroma sample's own offset from its position.
                        let at = |start: usize, i: usize, length: usize, out: usize, shift| {
                            start as f64
                                + (i as f64 + 0.5) * f64::from(step) * length as f64 / out as f64
                                - 0.5 * f64::from(1 << shift)
                        };
                        let px = at(region.x, x, region.width, output.0, sx);
                        let py = at(region.y, y, region.height, output.1, sy);
                        let want = match plane {
                            PlaneIndex::Y => 20.0 + px + py / 2.0,
                            PlaneIndex::U => 60.0 + px / 2.0,
                            PlaneIndex::V => 200.0 - py,
                        };
                        assert!(
                            (f64::from(sample) - want).abs() < 2.0,
                            "{format:?} {plane:?} {region:?} {output:?} ({x}, {y}): {sample}, not {want}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn deep_pictures_give_their_top_bits() {
    let depths = BitDepths {
        luma: BitDepth::TEN,
        chroma: BitDepth::new(12).unwrap(),
    };
    let deep = picture::<u16>(ChromaFormat::Yuv420, |plane, x, y| {
        let low = depths.plane(plane as usize).above_eight();
        noise(plane, x, y) << low | 1
    });
    let eight = picture::<u8>(ChromaFormat::Yuv420, noise);
    let deep = ShownFrame::High(ShownPicture::whole(&deep), depths);
    let eight = ShownFrame::Eight(ShownPicture::whole(&eight));
    let region = Region {
        x: 9,
        y: 4,
        width: 100,
        height: 80,
    };
    for output in [(100, 80), (31, 20)] {
        assert_eq!(i420(&deep, region, output), i420(&eight, region, output));
    }
}

#[test]
fn rgb_follows_the_signalled_colour() {
    // Red in full-range BT.709 and BT.601: Y, Cb, Cr.
    let red = |y, cb, cr| {
        picture::<u8>(ChromaFormat::Yuv420, move |plane, _, _| {
            [y, cb, cr][plane as usize]
        })
    };
    let signalled = |matrix| ColourInfo {
        description: Some(ColourDescription {
            matrix,
            ..ColourDescription::BT709
        }),
        full_range: true,
    };
    for (matrix, picture) in [(1, red(54, 99, 255)), (5, red(76, 85, 255))] {
        let frame = ShownFrame::Eight(ShownPicture::whole(&picture));
        for output in [SIZE, (40, 24), (7, 5)] {
            let rgb = rgb(&frame, signalled(matrix), WHOLE, output, RgbLayout::Rgb);
            for pixel in rgb.as_chunks::<3>().0 {
                assert!(
                    pixel[0] >= 252 && pixel[1] <= 3 && pixel[2] <= 3,
                    "{pixel:?}"
                );
            }
        }
    }
}

#[test]
fn both_layouts_hold_the_same_pixels() {
    let picture = picture::<u8>(ChromaFormat::Yuv422, noise);
    let frame = ShownFrame::Eight(ShownPicture::whole(&picture));
    let colour = ColourInfo::default();
    let region = Region {
        x: 3,
        y: 5,
        width: 90,
        height: 71,
    };
    for output in [(90, 71), (45, 35), (1, 1)] {
        let three = rgb(&frame, colour, region, output, RgbLayout::Rgb);
        let four = rgb(&frame, colour, region, output, RgbLayout::Rgba);
        for (a, b) in three.as_chunks::<3>().0.iter().zip(four.as_chunks::<4>().0) {
            assert_eq!((a.as_slice(), 255), (&b[..3], b[3]));
        }
    }
}

#[test]
fn a_scaler_goes_on_with_other_pictures_and_sizes() {
    let pictures = FORMATS.map(|format| picture::<u8>(format, noise));
    let mut scaler = RegionScaler::new();
    let colour = ColourInfo::default();
    for (width, height) in [(80, 48), (300, 200), (20, 12), (80, 48)] {
        for picture in &pictures {
            let frame = ShownFrame::Eight(ShownPicture::whole(picture));
            let mut data = vec![0; 3 * width * height];
            let out = RgbMut {
                data: &mut data,
                stride: 3 * width,
                width,
                height,
                layout: RgbLayout::Rgb,
            };
            scaler.to_rgb(&frame, colour, WHOLE, out).unwrap();
            let fresh = rgb(&frame, colour, WHOLE, (width, height), RgbLayout::Rgb);
            assert_eq!(data, fresh);
        }
    }
}

#[test]
fn bad_regions_and_outputs_are_errors() {
    let picture = picture::<u8>(ChromaFormat::Yuv420, noise);
    let frame = ShownFrame::Eight(ShownPicture::whole(&picture));
    let mut scaler = RegionScaler::new();
    let mut data = vec![0; 3 * 16 * 16];
    let mut to_rgb = |region, (width, height), stride, colour| {
        let out = RgbMut {
            data: &mut data,
            stride,
            width,
            height,
            layout: RgbLayout::Rgb,
        };
        scaler.to_rgb(&frame, colour, region, out)
    };
    let colour = ColourInfo::default();
    let region = |x, y, width, height| Region {
        x,
        y,
        width,
        height,
    };
    for bad in [
        region(0, 0, 0, 8),
        region(0, 0, 8, 0),
        region(160, 0, 2, 8),
        region(0, 90, 8, 8),
        region(usize::MAX, 0, 2, 2),
        region(1, 1, usize::MAX, usize::MAX),
    ] {
        assert_eq!(to_rgb(bad, (16, 16), 48, colour), Err(ScaleError::Region));
    }
    for (output, stride) in [
        ((0, 16), 48),
        ((16, 0), 48),
        ((16, 17), 48),
        ((16, 16), 47),
        ((16, 16), 49),
        ((usize::MAX, 1), usize::MAX),
        ((1, usize::MAX), 3),
    ] {
        assert_eq!(
            to_rgb(WHOLE, output, stride, colour),
            Err(ScaleError::Output)
        );
    }
    let identity = ColourInfo {
        description: Some(ColourDescription {
            matrix: 0,
            ..ColourDescription::BT709
        }),
        full_range: true,
    };
    assert_eq!(
        to_rgb(WHOLE, (16, 16), 48, identity),
        Err(ScaleError::Matrix)
    );
    assert_eq!(to_rgb(WHOLE, (16, 1), usize::MAX, colour), Ok(()));

    // Chroma planes of another size than the luma's half.
    let [mut y, mut u, mut v] = [vec![0; 256], vec![0; 256], vec![0; 256]];
    let planes = [
        PlaneViewMut::new(&mut y, 16, 16, 16).unwrap(),
        PlaneViewMut::new(&mut u, 16, 16, 16).unwrap(),
        PlaneViewMut::new(&mut v, 16, 8, 8).unwrap(),
    ];
    assert_eq!(
        scaler.to_i420(&frame, WHOLE, planes),
        Err(ScaleError::Output)
    );
}

#[test]
fn any_region_inside_gives_any_size() {
    // Every kind of ratio and offset, extreme ones too, without a panic; a flat
    // picture stays flat.
    const FLAT: u8 = 77;
    let pictures = FORMATS.map(|format| picture::<u8>(format, |_, _, _| i32::from(FLAT)));
    let mut state = 1u32;
    let mut below = |bound: usize| {
        // A linear congruential generator; its high bits.
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as usize % bound
    };
    for case in 0..400 {
        let (x, y) = (below(SIZE.0), below(SIZE.1));
        let region = Region {
            x,
            y,
            width: 1 + below(SIZE.0 - x),
            height: 1 + below(SIZE.1 - y),
        };
        let mut length = || {
            let bits = 1 + below(9);
            1 + below(1 << bits)
        };
        let output = (length(), length());
        let frame = ShownFrame::Eight(ShownPicture::whole(&pictures[case % FORMATS.len()]));
        let planes = i420(&frame, region, output);
        assert!(
            planes.iter().flatten().flatten().all(|&s| s == FLAT),
            "{region:?} to {output:?}"
        );
    }
}
