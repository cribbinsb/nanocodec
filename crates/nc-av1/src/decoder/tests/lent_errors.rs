//! What a plugged rate controller is lent of a kept picture's luma error
//! (`KeptStats::cell_errors`): the decoder's picture only, never the
//! encoder's unfiltered copy of an unread disposable picture.
use super::{Av1Backend, Decoder, config, ramp};
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Decision, Encoder, Feedback, FrameParams, RateConfig, RateControl,
    RateControlConfig, Retry,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// The luma cell errors of each kept picture, where the encoder lent them
/// (`KeptStats::cell_errors`): one row of 8x8 cells.
type LentErrors = Rc<RefCell<Vec<Option<Vec<u32>>>>>;

/// A rate controller coding every picture at one step and reading each kept
/// picture's first row of cell errors.
struct CellReader(LentErrors);

impl RateControl for CellReader {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, _frame: &FrameParams<'_>) -> Decision<'_> {
        Decision::Code(CodeDecision::at(48.))
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(_, stats) = event {
            self.0.borrow_mut().push(stats.cell_errors.map(|errors| {
                let mut row = vec![0; 128 / 8];
                errors.measure(0, 0, &mut row);
                row
            }));
        }
        None
    }
}

/// Each 8x8 cell's luma SSE along the first cell row, `a` against `b`.
fn cell_row_sse(a: &Picture, b: &Picture) -> Vec<u32> {
    let (a, b) = (a.plane(PlaneIndex::Y).view(), b.plane(PlaneIndex::Y).view());
    (0..a.width() / 8)
        .map(|cell| {
            (0..8)
                .flat_map(|y| {
                    let (ra, rb) = (a.row(y), b.row(y));
                    (cell * 8..cell * 8 + 8).map(move |x| {
                        let d = i32::from(ra[x]) - i32::from(rb[x]);
                        (d * d).unsigned_abs()
                    })
                })
                .sum()
        })
        .collect()
}

/// A plugged controller is lent a kept picture's cell errors only where the
/// reconstruction is what a decoder outputs: every error it is lent equals the
/// source against the decoder's picture, and an unread disposable picture
/// (left unfiltered, [`super::unread_disposable_pictures_run_no_filters`]) lends none
/// unless the caller reads the reconstruction.
#[test]
fn a_controller_is_lent_the_decoders_errors_only() {
    let coded = |read: bool| {
        let mut settings = config(128, 64, 230, 4);
        settings.intra_period = 300;
        settings.temporal_layers = 2;
        settings.params.set("layers.adaptive", 0.0);
        let mut encoder = Encoder::<Av1Backend>::new(settings).unwrap();
        encoder.set_reconstruction_read(read);
        let lent = LentErrors::default();
        encoder
            .set_rate_controller(
                Box::new(CellReader(Rc::clone(&lent))),
                RateControlConfig::new(400_000),
            )
            .unwrap();
        let mut decoder = Decoder::new();
        let frames = (0..12)
            .map(|frame| {
                let source = ramp(128, 64, frame);
                let packet = encoder.encode(&source);
                let decoded = decoder.decode(&packet.data).unwrap();
                (
                    packet.metadata.temporal_layer,
                    cell_row_sse(&source, &decoded),
                )
            })
            .collect::<Vec<_>>();
        let lent = lent.borrow().clone();
        (frames, lent)
    };
    for read in [true, false] {
        let (frames, lent) = coded(read);
        assert_eq!(frames.len(), lent.len());
        for (index, ((layer, decoded), lent)) in frames.iter().zip(&lent).enumerate() {
            match lent {
                Some(errors) => assert_eq!(errors, decoded, "read {read}, frame {index}"),
                None => assert!(
                    !read && *layer > 0,
                    "read {read}, frame {index}: a finished picture lent no errors"
                ),
            }
        }
        if !read {
            assert!(
                lent.iter().any(Option::is_none),
                "an unread disposable picture"
            );
        }
    }
}
