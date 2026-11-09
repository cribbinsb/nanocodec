//! Bounded H.266 §9.3 decoding of intra, skip, merge and AMVP CU syntax.
use crate::{
    contexts::Contexts,
    decoder_cabac::Reader,
    motion::Predictors,
    syntax::{Coding, merge_index},
};
use nc_common::decode::{DecodeError, Result};
use nc_encoder::{Mv, PredictionMode};

pub(crate) fn block(
    r: &mut Reader<'_>,
    c: &mut Contexts,
    inter: bool,
    p: &Predictors,
    side: usize,
) -> Result<Coding> {
    if inter && r.bin(&mut c.skip[p.skip_ctx])? {
        let index = merge_index(r, c, 0)?;
        return Ok(Coding {
            mode: PredictionMode::Inter(p.merge[index]),
            levels: std::array::from_fn(|p| {
                vec![0; if p == 0 { side * side } else { side * side / 4 }]
            }),
            merge: Some(index),
            skip: true,
            mvp: 0,
            intra_mode: crate::intra::DC,
            chroma_mode: crate::intra::DC,
        });
    }
    let intra = !inter || r.bin(&mut c.intra[p.intra_ctx])?;
    let mut coding = Coding {
        mode: PredictionMode::IntraDc,
        levels: std::array::from_fn(|p| {
            vec![0; if p == 0 { side * side } else { side * side / 4 }]
        }),
        merge: None,
        skip: false,
        mvp: 0,
        intra_mode: crate::intra::DC,
        chroma_mode: crate::intra::DC,
    };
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
            let pred = p.amvp[coding.mvp];
            let component = |p: i16, d: i32| {
                i16::try_from(i32::from(p) + d)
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
    let cb = r.bin(&mut c.cbf_cb)?;
    let cr = r.bin(&mut c.cbf_cr[usize::from(cb)])?;
    let y = (!intra && !cb && !cr) || r.bin(&mut c.cbf_y)?;
    for (plane, present) in [y, cb, cr].into_iter().enumerate() {
        if present {
            let side = side >> usize::from(plane != 0);
            coding.levels[plane] = crate::coeff::code(
                r,
                &mut c.coeff,
                &coding.levels[plane],
                side,
                usize::from(plane != 0),
            )?;
        }
    }
    Ok(coding)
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
