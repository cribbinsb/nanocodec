//! The square block-partition walk shared by all codecs.
//!
//! Every codec splits its top-level unit (superblock / CTU / macroblock)
//! with a quadtree; the decision of *where* to split belongs to the engine.
//! Nodes that straddle the frame edge must split until every leaf lies
//! inside the frame; nodes entirely outside are not coded at all (in all
//! three codecs, blocks outside the frame carry no syntax).

/// A square block (partition node or leaf) in luma sample coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    /// Left edge, in luma samples.
    pub x: usize,
    /// Top edge, in luma samples.
    pub y: usize,
    /// log2 of the side length, in luma samples.
    pub log2_size: u8,
}

impl Block {
    /// Side length in luma samples.
    #[must_use]
    pub fn size(&self) -> usize {
        1 << self.log2_size
    }

    /// The four quadrants, in raster (coding) order.
    #[must_use]
    pub fn quadrants(&self) -> [Block; 4] {
        let half = self.size() / 2;
        let child = |dx, dy| Block {
            x: self.x + dx,
            y: self.y + dy,
            log2_size: self.log2_size - 1,
        };
        [
            child(0, 0),
            child(half, 0),
            child(0, half),
            child(half, half),
        ]
    }

    /// True if the whole block lies inside a `width` x `height` frame.
    #[must_use]
    pub fn is_inside(&self, width: usize, height: usize) -> bool {
        self.x + self.size() <= width && self.y + self.size() <= height
    }
}

/// Split policy for intra bring-up: split down to `target_log2`, and further
/// only where the frame edge forces it.
pub(crate) fn should_split(
    node: &Block,
    target_log2: u8,
    min_log2: u8,
    width: usize,
    height: usize,
) -> bool {
    node.log2_size > min_log2 && (node.log2_size > target_log2 || !node.is_inside(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quadrants_tile_the_parent() {
        let b = Block {
            x: 64,
            y: 0,
            log2_size: 6,
        };
        let q = b.quadrants();
        assert_eq!(
            q[0],
            Block {
                x: 64,
                y: 0,
                log2_size: 5
            }
        );
        assert_eq!(
            q[3],
            Block {
                x: 96,
                y: 32,
                log2_size: 5
            }
        );
    }

    #[test]
    fn edge_nodes_split_inner_nodes_stop_at_target() {
        // 1280x720: the 64x64 superblock at y=704 straddles the bottom edge.
        let edge = Block {
            x: 0,
            y: 704,
            log2_size: 6,
        };
        assert!(should_split(&edge, 6, 3, 1280, 720));
        let inner = Block {
            x: 0,
            y: 0,
            log2_size: 4,
        };
        assert!(!should_split(&inner, 4, 3, 1280, 720));
        assert!(should_split(
            &Block {
                log2_size: 5,
                ..inner
            },
            4,
            3,
            1280,
            720
        ));
    }
}
