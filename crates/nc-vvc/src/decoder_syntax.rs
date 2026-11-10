//! Bounded H.266 §9.3 decoding of intra, skip, merge and AMVP CU syntax.
use crate::{
    contexts::Contexts,
    decoder_cabac::Reader,
    motion::{Amvr, Predictors},
    syntax::{Coding, merge_index},
    transform_tree,
};
use nc_common::decode::{DecodeError, Result};
use nc_encoder::{Mv, PredictionMode};

/// Zero levels for the coefficient walk's encoder-side input, which a
/// decoding walk reads but does not use: the largest TU's samples.
const ZERO_LEVELS: [i32; 1 << (2 * transform_tree::MAX_TB_LOG2)] =
    [0; 1 << (2 * transform_tree::MAX_TB_LOG2)];

/// Coding unit `cu`; coefficient-free planes keep empty levels.
/// Rectangular CUs (multi-type tree leaves) are inter only in our streams.
pub(crate) fn block(
    r: &mut Reader<'_>,
    c: &mut Contexts,
    inter: bool,
    p: &Predictors,
    cu: nc_encoder::Block,
) -> Result<Coding> {
    if inter && r.bin(&mut c.skip[p.skip_ctx])? {
        let index = merge_index(r, c, 0)?;
        return Ok(Coding {
            mode: PredictionMode::Inter(p.merge[index]),
            cu,
            levels: Default::default(),
            merge: Some(index),
            skip: true,
            mvp: 0,
            amvr: Amvr::Quarter,
            intra_mode: crate::intra::DC,
            chroma_mode: crate::intra::DC,
        });
    }
    let intra = !inter || r.bin(&mut c.intra[p.intra_ctx])?;
    let mut coding = Coding {
        mode: PredictionMode::IntraDc,
        cu,
        levels: Default::default(),
        merge: None,
        skip: false,
        mvp: 0,
        amvr: Amvr::Quarter,
        intra_mode: crate::intra::DC,
        chroma_mode: crate::intra::DC,
    };
    if intra && !cu.is_square() {
        return Err(DecodeError::Unsupported("VVC rectangular intra CU"));
    }
    if intra {
        coding.intra_mode =
            crate::intra::supported(crate::intra::mode(r, c, p.mpm, crate::intra::DC)?)?;
        coding.chroma_mode = crate::chroma::code(r, c, coding.intra_mode, coding.intra_mode)?;
    } else {
        if r.bin(&mut c.merge)? {
            coding.merge = Some(merge_index(r, c, 0)?);
        }
        let mv = if let Some(index) = coding.merge {
            p.merge[index]
        } else {
            let delta = read_mvd(r, c)?;
            coding.mvp = usize::from(r.bin(&mut c.mvp)?);
            if delta != [0; 2] {
                coding.amvr = crate::syntax::amvr_precision(r, c, Amvr::Quarter)?;
            }
            let pred = p.amvp[coding.amvr as usize][coding.mvp];
            let shift = coding.amvr.shift();
            let component = |p: i16, d: i32| {
                i16::try_from(i32::from(p) + (d << shift))
                    .map_err(|_| DecodeError::Unsupported("VVC motion vector range"))
            };
            Mv {
                x: component(pred.x, delta[0])?,
                y: component(pred.y, delta[1])?,
            }
        };
        coding.mode = PredictionMode::Inter(mv);
        if coding.merge.is_none() && !r.bin(&mut c.root_cbf)? {
            return Ok(coding);
        }
    }
    let luma_flag = intra || transform_tree::splits(&cu);
    let tu = transform_tree::unit_of(&cu);
    let count = transform_tree::count(&cu);
    for index in 0..count {
        let unit = transform_unit(r, c, (tu.width(), tu.height()), luma_flag)?;
        for (levels, unit) in coding.levels.iter_mut().zip(unit) {
            transform_tree::place(levels, count, index, unit);
        }
    }
    Ok(coding)
}

/// §7.3.11.10 `transform_unit` of luma size `size`, as `syntax::transform_unit`.
fn transform_unit(
    r: &mut Reader<'_>,
    c: &mut Contexts,
    (width, height): (usize, usize),
    luma_flag: bool,
) -> Result<[Vec<i32>; 3]> {
    let cb = r.bin(&mut c.cbf_cb)?;
    let cr = r.bin(&mut c.cbf_cr[usize::from(cb)])?;
    let y = (!luma_flag && !cb && !cr) || r.bin(&mut c.cbf_y)?;
    let mut levels: [Vec<i32>; 3] = Default::default();
    for (plane, present) in [y, cb, cr].into_iter().enumerate() {
        if present {
            let shift = usize::from(plane != 0);
            let size = (width >> shift, height >> shift);
            levels[plane] = crate::coeff::code_rect(
                r,
                &mut c.coeff,
                &ZERO_LEVELS[..size.0 * size.1],
                size,
                shift,
            )?;
        }
    }
    Ok(levels)
}

fn read_mvd(r: &mut Reader<'_>, c: &mut Contexts) -> Result<[i32; 2]> {
    let nonzero = [r.bin(&mut c.mvd[0])?, r.bin(&mut c.mvd[0])?];
    let greater = [
        nonzero[0] && r.bin(&mut c.mvd[1])?,
        nonzero[1] && r.bin(&mut c.mvd[1])?,
    ];
    let mut delta = [0; 2];
    for i in 0..2 {
        if !nonzero[i] {
            continue;
        }
        let magnitude = if greater[i] {
            let mut prefix = 0;
            while r.bypass()? {
                prefix += 1;
                if prefix > 15 {
                    return Err(DecodeError::Unsupported("VVC MVD prefix"));
                }
            }
            2 + (((1 << prefix) - 1) << 1) + r.bypass_bits(prefix + 1)?
        } else {
            1
        };
        delta[i] = if r.bypass()? {
            -(magnitude as i32)
        } else {
            magnitude as i32
        };
    }
    Ok(delta)
}
