//! Bounded reference retention and POC derivation for general VVC I/P pictures.
use crate::decoder_headers::{ReferenceEntry, Sequence, SliceHeader};
use nc_common::{
    Picture,
    decode::{DecodeError, Result},
};

#[derive(Debug, Default)]
pub(crate) struct References {
    pictures: Vec<(i32, Picture)>,
    current: Option<i32>,
}
impl References {
    pub fn prepare(
        &mut self,
        previous: Option<Picture>,
        sequence: &Sequence,
        header: &SliceHeader,
        kind: u8,
    ) -> Result<(i32, Vec<i32>)> {
        if let (Some(poc), Some(mut picture)) = (self.current, previous) {
            // Plane regions include alignment padding even with a zero border.
            // Shared interpolation requires those samples to replicate the edge.
            picture.extend_borders();
            self.pictures.push((poc, picture));
        }
        if matches!(kind, 7 | 8) {
            self.pictures.clear();
            self.current = None;
        }
        let lsb = header.picture.order.lsb as i32;
        let range = 1i32 << sequence.poc_bits;
        let poc = if let Some(cycle) = header.picture.order.msb_cycle {
            i32::try_from(i64::from(cycle) * i64::from(range) + i64::from(lsb))
                .map_err(|_| DecodeError::Unsupported("VVC POC range"))?
        } else if let Some(previous) = self.current {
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
                .ok_or(DecodeError::Malformed("VVC POC overflow"))?
        } else {
            lsb
        };
        let entries = &header.references[0].entries;
        let mut retained = Vec::with_capacity(entries.len());
        for entry in entries {
            let ReferenceEntry::Short(delta) = entry else {
                return Err(DecodeError::Unsupported("VVC general long-term reference"));
            };
            retained.push(
                poc.checked_add(*delta)
                    .ok_or(DecodeError::Malformed("VVC reference POC overflow"))?,
            );
        }
        self.pictures.retain(|(poc, _)| retained.contains(poc));
        let active = usize::from(header.active[0]);
        if active > retained.len() {
            return Err(DecodeError::Malformed("VVC active reference count"));
        }
        let active = retained[..active].to_vec();
        if active
            .iter()
            .any(|poc| !self.pictures.iter().any(|(stored, _)| stored == poc))
        {
            return Err(DecodeError::Malformed("VVC missing reference picture"));
        }
        // The selected 8-bit profile's DPB is bounded independently of RPL length.
        if self.pictures.len() > 16 {
            return Err(DecodeError::Unsupported("VVC DPB capacity"));
        }
        self.current = Some(poc);
        Ok((poc, active))
    }
    pub fn pictures(&self, pocs: &[i32]) -> Vec<&Picture> {
        pocs.iter()
            .map(|poc| {
                &self
                    .pictures
                    .iter()
                    .find(|(stored, _)| stored == poc)
                    .expect("validated active reference")
                    .1
            })
            .collect()
    }
}
