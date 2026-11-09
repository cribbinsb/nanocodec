//! `slice_data()` (§7.3.4): the macroblock loop of one slice, with
//! `mb_skip_run` (CAVLC) or `mb_skip_flag` / `end_of_slice_flag` (CABAC),
//! decoding and reconstructing each macroblock as it is parsed.

use super::cabac_syntax::CabacSyntax;
use super::cavlc::CavlcSyntax;
use super::mb::{self, MbExtra, PCM_CHROMA_SAMPLES, PCM_LUMA_SAMPLES, SliceParams};
use super::mbstate::{MbState, Neighbours};
use super::recon::{self, ReconContext};
use super::slice::SliceType;
use super::syntax::MbSyntax;
use super::transform::Residual;
use super::{DecodeError, Result};
use nc_common::Picture;

/// The state one slice's macroblocks are decoded into.
pub(super) struct SliceDecoder<'a> {
    pub params: SliceParams<'a>,
    pub recon: ReconContext<'a>,
    pub picture: &'a mut Picture,
    pub mbs: &'a mut [MbState],
    pub width_mbs: usize,
    /// `MbState::slice` of this slice's macroblocks.
    pub slice_no: u32,
    pub residual: &'a mut Residual,
    /// `QP_Y,PRED`: the slice QP, then the previous macroblock's.
    pub qp: i32,
    /// Macroblocks decoded so far.
    pub decoded: usize,
}

impl SliceDecoder<'_> {
    /// Decode (or skip) macroblock `addr` and reconstruct it.
    fn macroblock<S: MbSyntax>(
        &mut self,
        syntax: &mut S,
        addr: usize,
        skipped: bool,
    ) -> Result<()> {
        if addr >= self.mbs.len() {
            return Err(DecodeError::Malformed("slice runs past the picture"));
        }
        if self.mbs[addr].slice != 0 {
            return Err(DecodeError::Malformed("macroblock decoded twice"));
        }
        let nb = Neighbours::of(self.mbs, self.width_mbs, addr, self.slice_no);
        let mut cur = MbState::EMPTY;
        cur.slice = self.slice_no;
        let mut extra = MbExtra {
            pcm: [0; PCM_LUMA_SAMPLES + PCM_CHROMA_SAMPLES],
        };
        if skipped {
            mb::skip(&self.params, &nb, &mut cur, self.qp)?;
            syntax.no_qp_delta();
        } else {
            mb::decode(
                syntax,
                &self.params,
                &nb,
                &mut self.qp,
                &mut cur,
                self.residual,
                &mut extra,
            )?;
        }
        let position = (addr % self.width_mbs, addr / self.width_mbs);
        recon::reconstruct(
            &self.recon,
            self.picture,
            position,
            &cur,
            &nb,
            self.residual,
            &extra,
        )?;
        self.mbs[addr] = cur;
        self.decoded += 1;
        Ok(())
    }

    /// The CABAC macroblock loop from `first_mb`.
    pub fn cabac(&mut self, syntax: &mut CabacSyntax<'_>, first_mb: usize) -> Result<()> {
        let mut addr = first_mb;
        loop {
            let skipped = self.params.slice_type == SliceType::P && {
                let nb = Neighbours::of(
                    self.mbs,
                    self.width_mbs,
                    addr.min(self.mbs.len() - 1),
                    self.slice_no,
                );
                syntax.mb_skip_flag(&nb)
            };
            self.macroblock(syntax, addr, skipped)?;
            addr += 1;
            if syntax.end_of_slice() {
                return Ok(());
            }
        }
    }

    /// The CAVLC macroblock loop from `first_mb`.
    pub fn cavlc(&mut self, syntax: &mut CavlcSyntax<'_, '_>, first_mb: usize) -> Result<()> {
        let mut addr = first_mb;
        loop {
            if self.params.slice_type == SliceType::P {
                let run = syntax.mb_skip_run()? as usize;
                if run > self.mbs.len() {
                    return Err(DecodeError::Malformed("mb_skip_run"));
                }
                for _ in 0..run {
                    self.macroblock(syntax, addr, true)?;
                    addr += 1;
                }
                if run > 0 && !syntax.reader.more_rbsp_data() {
                    return Ok(());
                }
            }
            self.macroblock(syntax, addr, false)?;
            addr += 1;
            if !syntax.reader.more_rbsp_data() {
                return Ok(());
            }
        }
    }
}
