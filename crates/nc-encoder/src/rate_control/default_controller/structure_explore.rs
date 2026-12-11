//! A seeded random structure policy for measurement
//! (`rate.structure_explore_seed` and its `_stay`, `_flat` and `_greedy`
//! companions): at each decision point of the learned structure choice
//! (`structure_model.rs`) the option is drawn from a known distribution over
//! the admitted options, so every section's outcome is a labelled sample
//! with its selection probability logged (`sf_explore_prob`).
//!
//! The distribution at one decision, with `held` the option in force before
//! it (the one applied, not merely chosen: Gemini review 2026-12-11, B2.1)
//! and `winner` the trees' choice:
//! - greedy part, weight `greedy`: the trees' winner (an epsilon-greedy
//!   perturbation of the shipped policy, so the states it reaches are
//!   covered densely);
//! - sticky part, weight `1 - greedy`: `held` with probability `stay` where
//!   still admitted; the rest (all of it at a stretch's first decision) over
//!   the other admitted options, a share `flat` to the flat ones and the
//!   rest to the layered ones (each group uniform; one group alone takes
//!   it all), so flat stretches, where the distance-2 error goes unobserved,
//!   are as common as the deployed chooser makes them (review A5).
//!
//! Why: per-chunk labels (owner, 2026-12-11: "measure a label / quality vs
//! speed per chunk", "rather than say randomly switching", "probability of
//! stick > probability of switch"); plan:
//! ~/nanocodec-data/work/per-chunk-label-capture-plan-20261211.md. With
//! `rate.structure_model_dwell` above 1 the draw happens only at block
//! starts and holds the block (no random switch inside a label's horizon).
//!
//! The draw depends only on the seed and the decision's identity, so a
//! re-coded frame or a re-offered boundary cannot draw differently.
//! Measurement only: seed 0 (the default) constructs nothing and the trees
//! choose as shipped, byte for byte.

use nc_common::SplitMix64;

/// Mixed with the decision identity, so successive decisions' draws are
/// independent streams of one seed.
const DECISION_SALT: u64 = 0xD1B5_4A32_D192_ED03;
/// Option bits a mask holds at most.
pub(super) const MAX_OPTIONS: usize = 32;

/// The measurement policy of one stream.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Explore {
    seed: u64,
    /// Probability of keeping the option in force (sticky part).
    stay: f32,
    /// Share of a switch given to the flat options (sticky part).
    flat: f32,
    /// Weight of the trees' winner.
    greedy: f32,
}

/// One draw: the option index and the probability the policy gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Draw {
    pub index: usize,
    pub probability: f32,
}

/// The admitted options at one decision: their mask, the flat ones among
/// them, the option in force before it and the trees' winner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Menu {
    pub admitted: u32,
    pub flat: u32,
    pub held: Option<usize>,
    pub winner: Option<usize>,
}

impl Explore {
    /// The policy the parameters set; `None` when the seed is 0 (off).
    pub(super) fn of(seed: f32, stay: f32, flat: f32, greedy: f32) -> Option<Self> {
        // The seed is an integer carried in an f32 (exact to 2^24).
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let seed = seed.round() as u64;
        (seed != 0).then_some(Self {
            seed,
            stay: stay.clamp(0., 1.),
            flat: flat.clamp(0., 1.),
            greedy: greedy.clamp(0., 1.),
        })
    }

    /// Each admitted option's probability at `menu` (0 elsewhere).
    pub(super) fn distribution(&self, menu: Menu) -> [f32; MAX_OPTIONS] {
        let mut p = [0_f32; MAX_OPTIONS];
        if menu.admitted == 0 {
            return p;
        }
        let admitted = |index: usize| menu.admitted >> index & 1 == 1;
        let greedy = menu
            .winner
            .filter(|&w| admitted(w))
            .map_or(0., |_| self.greedy);
        if let Some(winner) = menu.winner.filter(|&w| admitted(w)) {
            p[winner] += greedy;
        }
        let sticky = 1. - greedy;
        let held = menu.held.filter(|&h| admitted(h));
        let mut rest = sticky;
        let mut others = menu.admitted;
        if let Some(held) = held {
            others &= !(1 << held);
            if others == 0 {
                p[held] += sticky;
                return p;
            }
            p[held] += sticky * self.stay;
            rest = sticky * (1. - self.stay);
        }
        let flat = others & menu.flat;
        let layered = others & !menu.flat;
        let flat_share = match (flat != 0, layered != 0) {
            (true, true) => self.flat,
            (true, false) => 1.,
            _ => 0.,
        };
        for (group, share) in [(flat, flat_share), (layered, 1. - flat_share)] {
            if group != 0 {
                #[expect(clippy::cast_precision_loss, reason = "at most 32 options")]
                let each = rest * share / group.count_ones() as f32;
                for (index, slot) in p.iter_mut().enumerate() {
                    if group >> index & 1 == 1 {
                        *slot += each;
                    }
                }
            }
        }
        p
    }

    /// The option for decision `id` at `menu`; `None` where nothing is
    /// admitted. The draw reads a 24-bit uniform grid, so an option's
    /// sampled mass is its probability rounded to multiples of 2^-24; the
    /// logged value is the nominal one (exact for the dyadic mixtures the
    /// capture uses: stay 0.5 / 0.75, flat 0.5, greedy 0 / 0.5 / 0.75 over
    /// three options give exact binary fractions only where the group sizes
    /// divide them, else an error below 1e-7).
    pub(super) fn draw(&self, id: u64, menu: Menu) -> Option<Draw> {
        let p = self.distribution(menu);
        let mut rng = SplitMix64::new(self.seed ^ id.wrapping_mul(DECISION_SALT));
        // 24 bits: a uniform value in [0, 1) exact in an f32.
        #[expect(clippy::cast_precision_loss, reason = "24 bits are exact in an f32")]
        let uniform = (rng.next_u64() >> 40) as f32 / (1_u32 << 24) as f32;
        let mut sum = 0.;
        let mut last = None;
        for (index, &probability) in p.iter().enumerate() {
            if probability > 0. {
                sum += probability;
                last = Some(Draw { index, probability });
                if uniform < sum {
                    return last;
                }
            }
        }
        // Rounding left the sum a hair under 1: the last option takes it.
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: u32 = 0b11;

    fn explore(stay: f32, flat: f32, greedy: f32) -> Explore {
        Explore::of(7., stay, flat, greedy).expect("on")
    }

    #[test]
    fn zero_seed_is_off() {
        assert_eq!(Explore::of(0., 0.75, 0.5, 0.), None);
    }

    #[test]
    fn distributions_sum_to_one_over_the_admitted() {
        let menus = [
            Menu {
                admitted: 0b11_1111,
                flat: FLAT,
                held: Some(2),
                winner: Some(4),
            },
            Menu {
                admitted: 0b10_0101,
                flat: FLAT,
                held: None,
                winner: Some(0),
            },
            Menu {
                admitted: 0b10_0100,
                flat: FLAT,
                held: Some(0),
                winner: None,
            },
            Menu {
                admitted: 0b1,
                flat: FLAT,
                held: Some(0),
                winner: Some(0),
            },
        ];
        for policy in [
            explore(0.75, 0.5, 0.),
            explore(0.9, 0.7, 0.5),
            explore(0., 0., 1.),
        ] {
            for menu in menus {
                let p = policy.distribution(menu);
                let total: f32 = p.iter().sum();
                assert!((total - 1.).abs() < 1e-5, "{policy:?} {menu:?} {p:?}");
                for (index, &q) in p.iter().enumerate() {
                    assert!(q == 0. || menu.admitted >> index & 1 == 1);
                }
            }
        }
    }

    #[test]
    fn the_sticky_part_weighs_flat_and_the_greedy_part_the_winner() {
        // F, T2, L3 admitted (indices 0, 4, 2), L3 held.
        let menu = Menu {
            admitted: 0b1_0101,
            flat: FLAT,
            held: Some(2),
            winner: Some(4),
        };
        let p = explore(0.75, 0.5, 0.).distribution(menu);
        assert!(
            (p[2] - 0.75).abs() < 1e-6 && (p[0] - 0.125).abs() < 1e-6,
            "{p:?}"
        );
        assert!((p[4] - 0.125).abs() < 1e-6, "{p:?}");
        let g = explore(0.75, 0.5, 0.5).distribution(menu);
        assert!((g[4] - (0.5 + 0.5 * 0.125)).abs() < 1e-6, "{g:?}");
        // First decision of a stretch: half to flat, half shared by the layered.
        let first = Menu { held: None, ..menu };
        let f = explore(0.75, 0.5, 0.).distribution(first);
        assert!(
            (f[0] - 0.5).abs() < 1e-6 && (f[2] - 0.25).abs() < 1e-6,
            "{f:?}"
        );
    }

    #[test]
    fn draws_replay_and_follow_the_distribution() {
        let policy = explore(0.75, 0.5, 0.);
        let menu = Menu {
            admitted: 0b1_0101,
            flat: FLAT,
            held: Some(2),
            winner: None,
        };
        let mut stays = 0;
        for id in 0..4000 {
            let draw = policy.draw(id, menu).expect("admitted");
            assert_eq!(Some(draw), policy.draw(id, menu));
            assert_eq!(draw.probability, policy.distribution(menu)[draw.index]);
            stays += usize::from(draw.index == 2);
        }
        // 3000 expected; sd about 27.
        assert!((2850..3150).contains(&stays), "{stays}");
        assert_eq!(
            policy.draw(
                0,
                Menu {
                    admitted: 0,
                    ..menu
                }
            ),
            None
        );
    }
}
