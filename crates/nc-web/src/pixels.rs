//! Explicit limited-range BT.601 conversion between browser RGBA and I420.

use nc_common::{Picture, PlaneIndex};

fn sample(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

/// Fill visible samples, averaging chroma over each 2x2 group before subsampling.
pub(crate) fn from_rgba(rgba: &[u8], picture: &mut Picture) {
    let width = picture.width();
    let height = picture.height();
    {
        let mut luma = picture.plane_mut(PlaneIndex::Y).view_mut();
        for y in 0..height {
            let row = luma.row_mut(y);
            for (x, pixel) in row.iter_mut().enumerate() {
                let p = &rgba[4 * (y * width + x)..][..3];
                *pixel = sample(
                    16 + ((66 * i32::from(p[0])
                        + 129 * i32::from(p[1])
                        + 25 * i32::from(p[2])
                        + 128)
                        >> 8),
                );
            }
        }
    }
    for y in 0..height / 2 {
        for x in 0..width / 2 {
            let mut rgb = [0; 3];
            for dy in 0..2 {
                for dx in 0..2 {
                    let offset = 4 * ((2 * y + dy) * width + 2 * x + dx);
                    for c in 0..3 {
                        rgb[c] += i32::from(rgba[offset + c]);
                    }
                }
            }
            let [r, g, b] = rgb.map(|v| (v + 2) / 4);
            picture.plane_mut(PlaneIndex::U).view_mut().row_mut(y)[x] =
                sample(128 + ((-38 * r - 74 * g + 112 * b + 128) >> 8));
            picture.plane_mut(PlaneIndex::V).view_mut().row_mut(y)[x] =
                sample(128 + ((112 * r - 94 * g - 18 * b + 128) >> 8));
        }
    }
    picture.extend_borders();
}

pub(crate) fn to_rgba(picture: &Picture) -> Vec<u8> {
    let width = picture.width();
    let height = picture.height();
    let mut rgba = vec![255; width * height * 4];
    let yp = picture.plane(PlaneIndex::Y).view();
    let up = picture.plane(PlaneIndex::U).view();
    let vp = picture.plane(PlaneIndex::V).view();
    for y in 0..height {
        let luma = yp.row(y);
        let chroma_u = up.row(y / 2);
        let chroma_v = vp.row(y / 2);
        for x in 0..width {
            let luma_delta = i32::from(luma[x]) - 16;
            let u_delta = i32::from(chroma_u[x / 2]) - 128;
            let v_delta = i32::from(chroma_v[x / 2]) - 128;
            let offset = 4 * (y * width + x);
            rgba[offset] = sample((298 * luma_delta + 409 * v_delta + 128) >> 8);
            rgba[offset + 1] =
                sample((298 * luma_delta - 100 * u_delta - 208 * v_delta + 128) >> 8);
            rgba[offset + 2] = sample((298 * luma_delta + 516 * u_delta + 128) >> 8);
        }
    }
    rgba
}

/// Match the harness's average of per-plane PSNR, weighted 6:1:1, capped at100dB.
pub(crate) fn psnr(reference: &Picture, decoded: &Picture) -> f64 {
    let mut score = 0.0;
    for (index, weight) in [
        (PlaneIndex::Y, 6.0),
        (PlaneIndex::U, 1.0),
        (PlaneIndex::V, 1.0),
    ] {
        let a = reference.plane(index).view();
        let b = decoded.plane(index).view();
        let sum: u64 = (0..a.height())
            .flat_map(|y| a.row(y).iter().zip(b.row(y)))
            .map(|(&x, &y)| i64::from(i32::from(x) - i32::from(y)).pow(2) as u64)
            .sum();
        let mse = sum as f64 / (a.width() * a.height()) as f64;
        let value = if sum == 0 {
            100.0
        } else {
            (10.0 * (65025.0 / mse).log10()).min(100.0)
        };
        score += weight * value;
    }
    score / 8.0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn neutral_extremes_and_psnr() {
        let mut p = Picture::new(4, 4, 0).unwrap();
        from_rgba(&[0; 64], &mut p);
        assert_eq!(p.plane(PlaneIndex::Y).view().row(0), [16; 4]);
        assert_eq!(p.plane(PlaneIndex::U).view().row(0), [128; 2]);
        assert!(
            to_rgba(&p)
                .as_chunks::<4>()
                .0
                .iter()
                .all(|c| *c == [0, 0, 0, 255])
        );
        from_rgba(&[255; 64], &mut p);
        assert_eq!(p.plane(PlaneIndex::Y).view().row(0), [235; 4]);
        assert_eq!(psnr(&p, &p), 100.0);
    }
}
