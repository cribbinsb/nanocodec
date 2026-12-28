//! Bounded reference retention and POC derivation for general VVC pictures
//! of samples `T` (8-bit `u8`, deeper `u16`). Each picture keeps its
//! geometry, from which a later picture's slices derive the scaling of
//! their references (reference picture resampling, H.266 §8.3.2).
use std::sync::Arc;

use crate::{
    decoder_blocks::{Geometry, Scaling},
    decoder_headers::{ReferenceEntry, Sequence, SliceHeader},
    decoder_metadata::FieldParity,
    headers::IDR_N_LP,
};
use nc_common::{
    ChromaFormat, DisplayQueue, MemoryAccount, OutputPicture, PacketTag, Picture, PictureRecycler,
    PlaneIndex, Sample, ShownPicture,
    decode::{DecodeError, Result},
};

/// Luma border allocated around decoded pictures so out-of-bounds motion
/// vectors up to ±80 luma samples (±40 chroma) borrow the reference plane
/// directly without copying a temporary window.
pub(crate) const REFERENCE_BORDER: usize = 80;

#[derive(Debug)]
pub(crate) struct References<T: Sample = u8> {
    /// The reference pictures: POC, shared samples and geometry.
    pictures: Vec<(i32, Arc<Picture<T>>, Geometry)>,
    current: Option<i32>,
    previous_tid0: Option<i32>,
    pending_output: DisplayQueue<(OutputPicture<T>, Option<FieldParity>)>,
    pending_field: Option<(FieldParity, OutputPicture<T>)>,
    ready_output: std::collections::VecDeque<OutputPicture<T>>,
    in_flight: Vec<Arc<Picture<T>>>,
    output_enabled: bool,
    reorder: usize,
    motion: Vec<crate::decoder_blocks::MotionField>,
    recycler: PictureRecycler<T>,
    /// A picture of the sequence was left out (`packet::leaves_nothing`).
    pub skipped: bool,
}

impl<T: Sample> Default for References<T> {
    fn default() -> Self {
        Self::charging(&MemoryAccount::default())
    }
}

impl<T: Sample> References<T> {
    /// An empty DPB whose pictures are charged to `account`.
    pub fn charging(account: &MemoryAccount) -> Self {
        Self {
            pictures: Vec::new(),
            current: None,
            previous_tid0: None,
            pending_output: DisplayQueue::default(),
            pending_field: None,
            ready_output: std::collections::VecDeque::new(),
            in_flight: Vec::new(),
            output_enabled: false,
            reorder: 0,
            motion: Vec::new(),
            recycler: PictureRecycler::charging(account),
            skipped: false,
        }
    }

    /// Earlier frames held, for reference or waiting for output.
    pub fn kept_frames(&self) -> usize {
        let waiting = self.pending_output.iter().map(|(output, _)| output);
        let mut buffers: Vec<_> = (self.pictures.iter())
            .map(|(_, picture, _)| Arc::as_ptr(picture))
            .chain(waiting.map(|output| Arc::as_ptr(&output.picture)))
            .collect();
        buffers.sort_unstable();
        buffers.dedup();
        buffers.len()
    }
}

impl<T: Sample> References<T> {
    /// Return a released `Arc<Picture<T>>` to the recycler immediately, or hold
    /// it until display-order output drops its remaining clone.
    pub fn recycle_arc(&mut self, arc_pic: Arc<Picture<T>>) {
        match Arc::try_unwrap(arc_pic) {
            Ok(pic) => self.recycler.give(pic),
            Err(shared) => {
                if self.in_flight.len() < 32 {
                    self.in_flight.push(shared);
                }
            }
        }
    }

    /// Obtain a `width` x `height` picture of `format` with
    /// [`REFERENCE_BORDER`] luma border from the DPB recycler, allocating only
    /// on DPB growth.
    pub fn take_picture(
        &mut self,
        width: usize,
        height: usize,
        format: ChromaFormat,
    ) -> Result<Picture<T>> {
        let mut i = 0;
        while i < self.in_flight.len() {
            if Arc::strong_count(&self.in_flight[i]) == 1 {
                let arc = self.in_flight.swap_remove(i);
                if let Ok(pic) = Arc::try_unwrap(arc) {
                    self.recycler.give(pic);
                }
            } else {
                i += 1;
            }
        }
        self.recycler
            .take_with_format(width, height, format, REFERENCE_BORDER)
            .map_err(DecodeError::from)
    }

    fn clear_pictures(&mut self) {
        let drained: Vec<_> = self.pictures.drain(..).map(|(_, arc, _)| arc).collect();
        for arc_pic in drained {
            self.recycle_arc(arc_pic);
        }
    }

    fn retain_pictures(&mut self, retained: &[Vec<i32>; 2]) {
        let mut i = 0;
        while i < self.pictures.len() {
            let poc = self.pictures[i].0;
            if retained.iter().any(|list| list.contains(&poc)) {
                i += 1;
            } else {
                let (_, arc_pic, _) = self.pictures.swap_remove(i);
                self.recycle_arc(arc_pic);
            }
        }
    }

    #[cfg(test)]
    pub fn prepare(
        &mut self,
        previous: Option<(Picture<T>, Geometry)>,
        sequence: &Sequence,
        header: &SliceHeader,
        (kind, starts_sequence): (u8, bool),
        temporal_id: u8,
        filler: Option<(&Arc<Picture<T>>, Geometry)>,
    ) -> Result<(i32, [Vec<i32>; 2])> {
        let shared = previous.map(|(mut picture, geometry)| {
            picture.extend_borders();
            (Arc::new(picture), geometry)
        });
        self.prepare_shared(
            shared,
            sequence,
            header,
            (kind, starts_sequence),
            temporal_id,
            filler,
        )
    }

    pub fn prepare_shared(
        &mut self,
        previous: Option<(Arc<Picture<T>>, Geometry)>,
        sequence: &Sequence,
        header: &SliceHeader,
        (kind, starts_sequence): (u8, bool),
        temporal_id: u8,
        filler: Option<(&Arc<Picture<T>>, Geometry)>,
    ) -> Result<(i32, [Vec<i32>; 2])> {
        if let (Some(poc), Some((picture, geometry))) = (self.current, previous) {
            self.pictures.push((poc, picture, geometry));
        }
        self.leave_for_sequence((kind, starts_sequence), header.no_prior_output)?;
        // An IDR picture, or an IRAP picture that starts a sequence
        // (`NoOutputBeforeRecoveryFlag`), marks every reference unused
        // (H.266 §8.3.2) and restarts the POC (§8.3.1).
        if matches!(kind, 7 | 8) || starts_sequence {
            self.clear_pictures();
            self.motion.clear();
            self.current = None;
            self.previous_tid0 = None;
        }
        let poc = self.derive_poc(sequence, header)?;
        let retained = self.entries(poc, header, sequence.poc_bits)?;
        // The first slice's lists mark the other pictures unused (§8.3.3).
        self.retain_pictures(&retained);
        // While recovering from a GDR picture that started the sequence,
        // listed pictures the DPB lacks are generated (§8.3.4).
        if let Some((filler, geometry)) = filler {
            for &listed in retained.iter().flatten() {
                if !self.pictures.iter().any(|(stored, ..)| *stored == listed) {
                    self.pictures.push((listed, Arc::clone(filler), geometry));
                }
            }
        }
        // Inactive RPL entries may become collocated references in a later
        // picture, so retain their motion alongside their decoded samples.
        self.motion
            .retain(|field| retained.iter().any(|list| list.contains(&field.poc)));
        let retained = self.active(retained, header)?;
        // The selected 8-bit profile's DPB is bounded independently of RPL length.
        if self.pictures.len() > 16 {
            return Err(DecodeError::Unsupported("VVC DPB capacity"));
        }
        self.current = Some(poc);
        if temporal_id == 1 && !header.picture.non_reference && !matches!(kind, 2 | 3) {
            self.previous_tid0 = Some(poc);
        }
        self.output_enabled = header.picture.output;
        self.reorder = sequence.dpb.last().unwrap()[1] as usize;
        Ok((poc, retained))
    }

    /// The pictures waiting leave, or are discarded, before the first picture of a
    /// sequence, and before no other (H.266 §C.5.2.2): at a CRA or GDR picture inside
    /// one, pictures still to come may be shown before those waiting.
    fn leave_for_sequence(
        &mut self,
        (kind, starts_sequence): (u8, bool),
        discard: bool,
    ) -> Result<()> {
        if !(matches!(kind, 7 | 8) || starts_sequence) {
            return Ok(());
        }
        // Where pictures were skipped, those waiting have waited longer than in a
        // full decode, which might have shown them by now: they are given out.
        if discard && !std::mem::take(&mut self.skipped) {
            self.pending_output.clear();
            self.pending_field = None;
        } else {
            self.flush_output()?;
        }
        self.pending_output.start_sequence(kind == IDR_N_LP);
        Ok(())
    }

    fn derive_poc(&self, sequence: &Sequence, header: &SliceHeader) -> Result<i32> {
        let lsb = header.picture.order.lsb as i32;
        let range = 1i32 << sequence.poc_bits;
        if let Some(cycle) = header.picture.order.msb_cycle {
            i32::try_from(i64::from(cycle) * i64::from(range) + i64::from(lsb))
                .map_err(|_| DecodeError::Unsupported("VVC POC range"))
        } else if let Some(previous) = self.previous_tid0 {
            let previous_lsb = previous.rem_euclid(range);
            let mut msb = previous - previous_lsb;
            if lsb < previous_lsb && previous_lsb - lsb >= range / 2 {
                msb = msb
                    .checked_add(range)
                    .ok_or(DecodeError::Malformed("VVC POC overflow"))?;
            } else if lsb > previous_lsb && lsb - previous_lsb > range / 2 {
                msb = msb
                    .checked_sub(range)
                    .ok_or(DecodeError::Malformed("VVC POC overflow"))?;
            }
            msb.checked_add(lsb)
                .ok_or(DecodeError::Malformed("VVC POC overflow"))
        } else {
            Ok(lsb)
        }
    }

    /// The active reference POCs of a later slice `header` of picture `poc`
    /// (§8.3.2), each in the DPB.
    pub fn slice_lists(
        &self,
        poc: i32,
        header: &SliceHeader,
        poc_bits: u8,
    ) -> Result<[Vec<i32>; 2]> {
        self.active(self.entries(poc, header, poc_bits)?, header)
    }

    fn entries(&self, poc: i32, header: &SliceHeader, poc_bits: u8) -> Result<[Vec<i32>; 2]> {
        let range = 1i64 << poc_bits;
        let mut lists: [Vec<i32>; 2] = [Vec::new(), Vec::new()];
        for (list, selected) in header.references.iter().enumerate() {
            for (entry, msb_cycle) in selected.entries.iter().zip(&selected.msb_cycles) {
                let reference = match (entry, msb_cycle) {
                    (ReferenceEntry::Short(delta), _) => i64::from(poc) + i64::from(*delta),
                    (ReferenceEntry::Long(lsb), Some(cycle)) => {
                        let lsb = i64::from(lsb.ok_or(DecodeError::Malformed("VVC LTRP LSB"))?);
                        i64::from(poc)
                            - i64::from(*cycle) * range
                            - i64::from(poc).rem_euclid(range)
                            + lsb
                    }
                    (ReferenceEntry::Long(lsb), None) => {
                        let lsb = i64::from(lsb.ok_or(DecodeError::Malformed("VVC LTRP LSB"))?);
                        self.pictures
                            .iter()
                            .map(|(stored, ..)| i64::from(*stored))
                            .find(|stored| stored.rem_euclid(range) == lsb)
                            .unwrap_or(i64::from(poc) - i64::from(poc).rem_euclid(range) + lsb)
                    }
                };
                lists[list].push(
                    i32::try_from(reference)
                        .map_err(|_| DecodeError::Malformed("VVC reference POC overflow"))?,
                );
            }
        }
        Ok(lists)
    }

    /// The first `header.active` POCs of each of `lists`, each in the DPB.
    fn active(&self, mut lists: [Vec<i32>; 2], header: &SliceHeader) -> Result<[Vec<i32>; 2]> {
        for (list, &count) in lists.iter_mut().zip(&header.active) {
            if usize::from(count) > list.len() {
                return Err(DecodeError::Malformed("VVC active reference count"));
            }
            list.truncate(usize::from(count));
            if list
                .iter()
                .any(|poc| !self.pictures.iter().any(|(stored, ..)| stored == poc))
            {
                return Err(DecodeError::Malformed("VVC missing reference picture"));
            }
        }
        Ok(lists)
    }

    /// The current picture is not output (a picture recovering from a GDR
    /// picture that started the sequence, §8.1.1 `PictureOutputFlag`).
    pub fn withhold_output(&mut self) {
        self.output_enabled = false;
    }

    pub fn queue_output(
        &mut self,
        output: OutputPicture<T>,
        field: Option<FieldParity>,
    ) -> Result<()> {
        if self.output_enabled {
            let order = i64::from(self.current.unwrap());
            self.pending_output
                .push(order, self.reorder, (output, field));
        } else {
            self.pending_output.set_depth(self.reorder);
        }
        while let Some((output, field)) = self.pending_output.next_due() {
            self.output(output, field)?;
        }
        Ok(())
    }

    /// `output`, a frame or a `field` of one, takes its turn: a field waits for
    /// the other one of its frame.
    fn output(&mut self, output: OutputPicture<T>, field: Option<FieldParity>) -> Result<()> {
        let Some(parity) = field else {
            self.pending_field = None;
            self.ready_output.push_back(output);
            return Ok(());
        };
        match self.pending_field.take() {
            Some((prev_parity, prev_pic))
                if prev_parity != parity
                    && prev_pic.size == output.size
                    && prev_pic.depths == output.depths =>
            {
                if !prev_pic.tag.wanted && !output.tag.wanted {
                    return Ok(());
                }
                let (top, bottom) = match parity {
                    FieldParity::Bottom => (&prev_pic, &output),
                    FieldParity::Top => (&output, &prev_pic),
                };
                let interleaved = interleave_fields(top, bottom, &mut self.recycler)?;
                self.ready_output.extend(interleaved);
            }
            _ => {
                self.pending_field = Some((parity, output));
            }
        }
        Ok(())
    }

    pub fn next_output(&mut self) -> Option<OutputPicture<T>> {
        self.ready_output.pop_front()
    }

    pub fn flush_output(&mut self) -> Result<()> {
        for (output, field) in self.pending_output.release() {
            self.output(output, field)?;
        }
        Ok(())
    }

    /// Pictures waiting for their turn.
    pub fn waiting(&self) -> usize {
        self.pending_output.len()
    }

    pub fn record_motion(&mut self, field: crate::decoder_blocks::MotionField) {
        self.motion.push(field);
    }

    /// Whether `poc` was kept in the DPB by the latest `prepare_shared`.
    pub fn has_picture(&self, poc: i32) -> bool {
        self.pictures.iter().any(|(stored, ..)| *stored == poc)
    }

    pub fn temporal<'a>(
        &'a self,
        poc: i32,
        lists: [&'a [i32]; 2],
        header: &SliceHeader,
        ctu_log2: u8,
    ) -> Option<crate::decoder_blocks::Temporal<'a>> {
        if !header.picture.motion.temporal || header.kind == 2 {
            return None;
        }
        let [list, index] = header.collocated.map(usize::from);
        let selected = *lists[list].get(index)?;
        let field = self.motion.iter().find(|f| f.poc == selected)?;
        Some(crate::decoder_blocks::Temporal::new(
            field, poc, lists, header, ctu_log2,
        ))
    }

    pub fn pictures(&self, pocs: &[i32]) -> Vec<&Picture<T>> {
        pocs.iter().map(|&poc| &*self.stored(poc).1).collect()
    }

    /// The scaling of each of the references `pocs` onto a picture of
    /// geometry `current`, `None` for an unscaled one (§8.3.2).
    pub fn scalings(
        &self,
        pocs: &[i32],
        current: Geometry,
        sequence: &Sequence,
    ) -> Result<Vec<Option<Scaling>>> {
        pocs.iter()
            .map(|&poc| {
                Scaling::between(
                    current,
                    self.stored(poc).2,
                    sequence.tools.chroma_collocated,
                )
            })
            .collect()
    }

    /// The stored reference picture `poc`.
    fn stored(&self, poc: i32) -> &(i32, Arc<Picture<T>>, Geometry) {
        self.pictures
            .iter()
            .find(|(stored, ..)| *stored == poc)
            .expect("validated active reference")
    }
}

fn interleave_fields<T: Sample>(
    top: &OutputPicture<T>,
    bottom: &OutputPicture<T>,
    pictures: &mut PictureRecycler<T>,
) -> Result<Option<OutputPicture<T>>> {
    let (w, h) = top.size;
    let full_h = 2 * h;
    let (Some(top_view), Some(bot_view)) = (
        ShownPicture::window(&top.picture, top.origin, top.size),
        ShownPicture::window(&bottom.picture, bottom.origin, bottom.size),
    ) else {
        return Ok(None);
    };
    let mut frame = pictures.take_with_format(w, full_h, top.picture.chroma_format(), 0)?;
    for plane in PlaneIndex::ALL {
        let t_plane = top_view.plane(plane);
        let b_plane = bot_view.plane(plane);
        let (pw, ph) = (t_plane.width(), t_plane.height());
        let mut dst = frame.plane_mut(plane).view_mut();
        for y in 0..ph {
            dst.row_mut(2 * y)[..pw].copy_from_slice(t_plane.row(y));
            dst.row_mut(2 * y + 1)[..pw].copy_from_slice(b_plane.row(y));
        }
    }
    Ok(Some(OutputPicture {
        picture: Arc::new(frame),
        origin: (0, 0),
        size: (w, full_h),
        depths: top.depths,
        // Their packets need not come in output order.
        tag: if top.tag.time <= bottom.tag.time {
            PacketTag::of_fields(top.tag, bottom.tag)
        } else {
            PacketTag::of_fields(bottom.tag, top.tag)
        },
        colour: top.colour,
        monochrome: top.monochrome,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::BitDepths;

    const CRA_NUT: u8 = 9;

    /// The picture `poc`, whose samples say so, is decoded.
    fn decoded(references: &mut References, poc: i32) {
        let mut picture = Picture::new(2, 2, 0).unwrap();
        picture.plane_mut(PlaneIndex::Y).view_mut().fill(poc as u8);
        references.current = Some(poc);
        let output = OutputPicture {
            origin: (0, 0),
            size: (2, 2),
            picture: Arc::new(picture),
            depths: BitDepths::EIGHT,
            tag: PacketTag::default(),
            colour: nc_common::ColourInfo::default(),
            monochrome: false,
        };
        references.queue_output(output, None).unwrap();
    }

    /// The pictures given out so far.
    fn shown(references: &mut References) -> Vec<u8> {
        let value = |p: OutputPicture| p.picture.plane(PlaneIndex::Y).view().row(0)[0];
        std::iter::from_fn(|| references.next_output())
            .map(value)
            .collect()
    }

    fn reordering(depth: usize) -> References {
        let mut references = References {
            output_enabled: true,
            reorder: depth,
            ..References::default()
        };
        references.pending_output.start_sequence(true);
        references
    }

    #[test]
    fn b_pictures_leave_in_display_order() {
        let mut references = reordering(1);
        for poc in [0, 2, 1] {
            decoded(&mut references, poc);
        }
        assert_eq!(shown(&mut references), [0, 1, 2]);
    }

    /// The RASL picture 6 of a CRA picture inside a sequence (12) is shown before 8,
    /// decoded ahead of the CRA picture.
    #[test]
    fn a_cra_picture_inside_a_sequence_releases_nothing() {
        let mut references = reordering(2);
        for poc in [0, 4, 8] {
            decoded(&mut references, poc);
        }
        references
            .leave_for_sequence((CRA_NUT, false), false)
            .unwrap();
        for poc in [12, 6] {
            decoded(&mut references, poc);
        }
        references.flush_output().unwrap();
        assert_eq!(shown(&mut references), [0, 4, 6, 8, 12]);
        // One that starts a sequence is preceded by everything waiting.
        decoded(&mut references, 20);
        references
            .leave_for_sequence((CRA_NUT, true), false)
            .unwrap();
        decoded(&mut references, 3);
        references.flush_output().unwrap();
        assert_eq!(shown(&mut references), [20, 3]);
    }
}
