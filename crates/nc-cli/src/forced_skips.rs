//! The forced-skip oracle's two options (`nc_encoder` `forced_skip.rs`;
//! `tools/dev/forced_skip.py` writes the masks and reads the logs).
//!
//! Diagnostic: they measure what a skip costs in the closed loop; they are
//! never part of an encoding.
//!
//! - `--forced-skips FILE`: the 16x16 blocks coded as the codec's skip at
//!   its skip vector, by input frame. Text: a line `frame N`, then one line
//!   `X Y` per block (luma position of its top-left sample, a multiple of
//!   16); repeat for further frames.
//! - `--forced-skips-log FILE`: after the encode, the forced blocks the
//!   kept codings coded as skips, as CSV `frame,x,y,mv_x,mv_y` (vector in
//!   the codec's units). A forced block missing from it was decided as
//!   usual (`forced_skip.rs` says when).

use std::io::Write;

use nc_encoder::{AppliedSkip, FORCED_SKIP_LOG2, ForcedSkipMap};

/// Parse a `--forced-skips` file's `text`.
pub(crate) fn parse(text: &str) -> Result<ForcedSkipMap, String> {
    let mut map = ForcedSkipMap::new();
    let mut current: Option<u64> = None;
    let side = 1u32 << FORCED_SKIP_LOG2;
    for (line, row) in text.lines().enumerate() {
        let bad = || format!("--forced-skips line {}: {row:?}", line + 1);
        let row = row.trim();
        if row.is_empty() {
            continue;
        }
        if let Some(frame) = row.strip_prefix("frame ") {
            let frame = frame.trim().parse().map_err(|_| bad())?;
            map.entry(frame).or_default();
            current = Some(frame);
            continue;
        }
        let blocks = current
            .and_then(|frame| map.get_mut(&frame))
            .ok_or_else(bad)?;
        let mut parts = row.split_whitespace().map(str::parse::<u32>);
        let (Some(Ok(x)), Some(Ok(y)), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(bad());
        };
        if x % side != 0 || y % side != 0 {
            return Err(format!("{}: not a 16x16 block position", bad()));
        }
        blocks.push((x, y));
    }
    Ok(map)
}

/// Write the `--forced-skips-log` CSV of `applied`.
pub(crate) fn write_log(out: &mut impl Write, applied: &[AppliedSkip]) -> std::io::Result<()> {
    writeln!(out, "frame,x,y,mv_x,mv_y")?;
    for skip in applied {
        writeln!(
            out,
            "{},{},{},{},{}",
            skip.frame, skip.x, skip.y, skip.mv.0, skip.mv.1
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blocks_by_frame() {
        let map = parse("frame 1\n0 16\n32 0\n\nframe 7\n16 16\n").unwrap();
        assert_eq!(map[&1], vec![(0, 16), (32, 0)]);
        assert_eq!(map[&7], vec![(16, 16)]);
    }

    #[test]
    fn refuses_a_block_off_the_grid_or_before_a_frame() {
        assert!(parse("frame 1\n8 0\n").is_err());
        assert!(parse("0 0\n").is_err());
        assert!(parse("frame 1\n0\n").is_err());
    }

    #[test]
    fn logs_one_line_per_applied_skip() {
        let mut out = Vec::new();
        let applied = [AppliedSkip {
            frame: 2,
            x: 16,
            y: 32,
            mv: (-3, 4),
        }];
        write_log(&mut out, &applied).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "frame,x,y,mv_x,mv_y\n2,16,32,-3,4\n"
        );
    }
}
