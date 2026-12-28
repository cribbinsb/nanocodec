//! The one SEI message (Annex D) that tells where decoding can begin: the
//! recovery point (§D.1.8, §D.2.8).

use nc_common::decode::Result;
use nc_common::nal::SEI_RECOVERY_POINT;

use super::reader::Reader;

/// The byte that continues a `payloadType` or `payloadSize`.
const CONTINUED: u8 = 0xff;

/// Whether the SEI RBSP has a recovery point whose picture is itself exact:
/// `recovery_frame_cnt` 0 (§D.2.8). A later recovery (intra refresh) shows
/// inexact pictures on the way, and is no place to begin.
pub(super) fn is_exact_recovery_point(rbsp: &[u8]) -> bool {
    recovery_frame_count(rbsp) == Some(0)
}

/// `recovery_frame_cnt` of the recovery point among the messages of SEI RBSP
/// `rbsp`: the frames after its access unit until the pictures are right in
/// output order. `None` without one, or in a damaged unit.
fn recovery_frame_count(rbsp: &[u8]) -> Option<u32> {
    let mut rest = rbsp;
    // The last byte that is not zero holds the trailing bits.
    while rest.iter().skip(1).any(|&byte| byte != 0) {
        let kind = message_field(&mut rest)?;
        let size = message_field(&mut rest)? as usize;
        let (payload, after) = rest.split_at_checked(size)?;
        rest = after;
        if kind == SEI_RECOVERY_POINT {
            let count: Result<u32> = Reader::new(payload).ue();
            return count.ok();
        }
    }
    None
}

/// `payloadType` or `payloadSize` (§7.3.2.3.1) at the start of `data`, which
/// moves past it.
fn message_field(data: &mut &[u8]) -> Option<u32> {
    let mut value: u32 = 0;
    loop {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        value = value.checked_add(u32::from(byte))?;
        if byte != CONTINUED {
            return Some(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_recovery_point_among_other_messages() {
        // A 256-byte user data message, then a recovery point: ue(v) 0 is `1`.
        let mut rbsp = vec![5, 0xff, 1];
        rbsp.extend([0xaa; 256]);
        rbsp.extend([6, 1, 0b1100_0000, 0x80]);
        assert_eq!(recovery_frame_count(&rbsp), Some(0));
        // ue(v) 2 is `011`.
        assert_eq!(recovery_frame_count(&[6, 1, 0b0110_0000, 0x80]), Some(2));
        assert_eq!(recovery_frame_count(&[5, 1, 0, 0x80]), None);
        // Damaged: a size past the end, a type that never ends.
        assert_eq!(recovery_frame_count(&[6, 9, 0x80, 0x80]), None);
        assert_eq!(recovery_frame_count(&[0xff; 8]), None);
        assert_eq!(recovery_frame_count(&[]), None);
    }
}
