//! Explicit limited-range BT.601 conversion between browser RGBA and I420.

use nc_common::{Picture, PlaneIndex, ShownPicture};
use nc_dsp::Dsp;

/// Fill the visible samples of `picture` from packed RGBA (limited-range
/// BT.601, chroma from each 2x2 group's mean) with this instance's SIMD
/// kernels, then extend the borders.
pub(crate) fn from_rgba(dsp: &Dsp, rgba: &[u8], picture: &mut Picture) {
    let [luma, cb, cr] = picture.planes_mut();
    dsp.rgba_to_i420(
        rgba,
        &mut luma.view_mut(),
        &mut cb.view_mut(),
        &mut cr.view_mut(),
    );
    picture.extend_borders();
}

/// Copy `picture`'s visible samples into `target`, reusing its buffer when
/// the size matches.
pub(crate) fn copy_into(picture: &Picture, target: &mut Option<Picture>) {
    let reusable = target
        .as_ref()
        .is_some_and(|t| (t.width(), t.height()) == (picture.width(), picture.height()));
    if !reusable {
        *target = Some(picture.clone());
        return;
    }
    let target = target.as_mut().expect("checked above");
    for plane in PlaneIndex::ALL {
        target
            .plane_mut(plane)
            .view_mut()
            .copy_from(&picture.plane(plane).view());
    }
}

/// Display conversion of the visible picture into `rgba` (exactly
/// `4 * width * height` bytes), with this instance's SIMD kernels.
pub(crate) fn to_rgba(dsp: &Dsp, picture: ShownPicture<'_>, rgba: &mut [u8]) {
    dsp.i420_to_rgba(
        &picture.plane(PlaneIndex::Y),
        &picture.plane(PlaneIndex::U),
        &picture.plane(PlaneIndex::V),
        rgba,
    );
}

/// Match the harness's average of per-plane PSNR, weighted 6:1:1, capped at100dB.
pub(crate) fn psnr(reference: &Picture, decoded: ShownPicture<'_>) -> f64 {
    let mut score = 0.0;
    for (index, weight) in [
        (PlaneIndex::Y, 6.0),
        (PlaneIndex::U, 1.0),
        (PlaneIndex::V, 1.0),
    ] {
        let a = reference.plane(index).view();
        let b = decoded.plane(index);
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
        from_rgba(&Dsp::new(), &[0; 64], &mut p);
        assert_eq!(p.plane(PlaneIndex::Y).view().row(0), [16; 4]);
        assert_eq!(p.plane(PlaneIndex::U).view().row(0), [128; 2]);
        let mut rgba = [0; 64];
        to_rgba(&Dsp::new(), ShownPicture::whole(&p), &mut rgba);
        assert!(rgba.as_chunks::<4>().0.iter().all(|c| *c == [0, 0, 0, 255]));
        from_rgba(&Dsp::new(), &[255; 64], &mut p);
        assert_eq!(p.plane(PlaneIndex::Y).view().row(0), [235; 4]);
        to_rgba(&Dsp::new(), ShownPicture::whole(&p), &mut rgba);
        assert!(rgba.as_chunks::<4>().0.iter().all(|c| *c == [255; 4]));
        assert_eq!(psnr(&p, ShownPicture::whole(&p)), 100.0);
    }
}
