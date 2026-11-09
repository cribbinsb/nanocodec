//! Bounded H.266 §9.3 decoding of intra, skip, merge and AMVP CU syntax.
use crate::{contexts::Contexts, decoder_cabac::Reader, motion::Predictors, syntax::Coding};
use nc_common::decode::{DecodeError, Result};
use nc_encoder::{Mv, PredictionMode};

pub(crate) fn block(
    r: &mut Reader<'_>,
    c: &mut Contexts,
    inter: bool,
    p: &Predictors,
) -> Result<Coding> {
    if inter && r.bin(&mut c.skip[p.skip_ctx])? {
        return Ok(Coding {
            mode: PredictionMode::Inter(p.merge),
            levels: [0; 3],
            merge: true,
            skip: true,
            mvp: 0,
        });
    }
    let intra = !inter || r.bin(&mut c.intra[p.intra_ctx])?;
    let mut coding = Coding {
        mode: PredictionMode::IntraDc,
        levels: [0; 3],
        merge: false,
        skip: false,
        mvp: 0,
    };
    if intra {
        if !r.bin(&mut c.mpm)?
            || !r.bin(&mut c.planar)?
            || r.bypass()?
            || r.bin(&mut c.chroma_mode)?
        {
            return Err(DecodeError::Unsupported("VVC intra mode"));
        }
    } else {
        coding.merge = r.bin(&mut c.merge)?;
        let mv = if coding.merge {
            p.merge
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
        if !coding.merge && !r.bin(&mut c.root_cbf)? {
            return Ok(coding);
        }
    }
    let cb = r.bin(&mut c.cbf_cb)?;
    let cr = r.bin(&mut c.cbf_cr[usize::from(cb)])?;
    let y = (!intra && !cb && !cr) || r.bin(&mut c.cbf_y)?;
    for (plane, present) in [y, cb, cr].into_iter().enumerate() {
        if present {
            coding.levels[plane] = read_residual(r, c, usize::from(plane != 0))?;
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

fn read_residual(r: &mut Reader<'_>, c: &mut Contexts, ch: usize) -> Result<i32> {
    if r.bin(&mut c.last_x[ch])? || r.bin(&mut c.last_y[ch])? {
        return Err(DecodeError::Unsupported("VVC AC coefficients"));
    }
    let mut magnitude = 1;
    if r.bin(&mut c.greater1[ch])? {
        let parity = u32::from(r.bin(&mut c.parity[ch])?);
        magnitude = 2 + parity;
        if r.bin(&mut c.greater2[ch])? {
            magnitude = 4 + parity + 2 * read_remainder(r)?;
        }
    }
    if magnitude > 32767 {
        return Err(DecodeError::Malformed("VVC coefficient range"));
    }
    Ok(if r.bypass()? {
        -(magnitude as i32)
    } else {
        magnitude as i32
    })
}

fn read_remainder(r: &mut Reader<'_>) -> Result<u32> {
    let mut prefix = 0;
    while r.bypass()? {
        prefix += 1;
        if prefix > 19 {
            return Err(DecodeError::Malformed("VVC residual prefix"));
        }
    }
    if prefix < 5 {
        Ok(prefix)
    } else {
        let bits = prefix - 5;
        Ok(5 + ((1 << bits) - 1) + r.bypass_bits(bits)?)
    }
}
