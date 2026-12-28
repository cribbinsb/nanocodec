//! The kept picture's per-cell luma error through the rate control trait
//! (`rate_control/api.rs` `KeptStats::cell_errors`): a controller measures
//! the cells it reads, run by run or cell by cell, as it reads them.
//! Checked against the encoder's own whole-picture luma MSE (all cells of a
//! picture with no padding sum to it), a cell measured alone against the
//! same cell of a row's run, and measuring changes no stream. H.264 and
//! HEVC.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FrameParams,
    FrameRate, Grid8, ParamOverrides, RateConfig, RateControl, RateControlConfig, Retry,
    StreamSignal,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A picture of whole 16x16 blocks: no padding, so the cells cover the
/// visible picture exactly.
const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 6;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 16.;
/// Samples per cell.
const CELL_SAMPLES: f64 = 64.;

/// A texture panning one sample a frame.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + index;
                *v = ((x * 13 + y * 7 + (x * y) % 17) % 200 + 20) as u8;
            }
        }
    }
    picture
}

/// Which cells the probe measures.
#[derive(Clone, Copy)]
enum Cells {
    None,
    /// Each row as one run.
    All,
    /// Every other row, cell by cell.
    EvenRows,
}

/// Per kept picture: the luma MSE, and each cell's (measured, error).
type Seen = Vec<(Option<f64>, Option<Vec<(bool, u32)>>)>;

struct Probe {
    cells: Cells,
    grid: Option<Grid8>,
    seen: Arc<Mutex<Seen>>,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.grid = frame.blocks.map(|cells| cells.grid);
        Decision::Code(CodeDecision {
            picture_mse: true,
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(_, stats) = event {
            let errors = stats.cell_errors.expect("the kept picture is at hand");
            let grid = self.grid.expect("an analysed picture has its cells");
            assert_eq!(errors.cells(), grid.len());
            let mut cells = vec![(false, 0); grid.len()];
            for row in 0..grid.rows {
                let run = &mut cells[row * grid.cols..(row + 1) * grid.cols];
                match self.cells {
                    Cells::All => {
                        let mut out = vec![0; grid.cols];
                        errors.measure(row, 0, &mut out);
                        for (cell, error) in run.iter_mut().zip(out) {
                            *cell = (true, error);
                        }
                    }
                    Cells::EvenRows if row.is_multiple_of(2) => {
                        for (col, cell) in run.iter_mut().enumerate() {
                            let mut out = [0];
                            errors.measure(row, col, &mut out);
                            *cell = (true, out[0]);
                        }
                    }
                    Cells::None | Cells::EvenRows => {}
                }
            }
            let measured = !matches!(self.cells, Cells::None);
            self.seen
                .lock()
                .unwrap()
                .push((stats.luma_mse, measured.then_some(cells)));
        }
        None
    }
}

/// What the probe naming `cells` saw, and the stream.
fn code<B: CodecBackend>(codec: Codec, cells: Cells) -> (Seen, Vec<u8>) {
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    })
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let probe = Probe {
        cells,
        grid: None,
        seen: Arc::clone(&seen),
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    let mut stream = Vec::new();
    for index in 0..FRAMES {
        stream.extend_from_slice(&encoder.encode(&frame(index)).data);
    }
    let seen = seen.lock().unwrap().clone();
    (seen, stream)
}

fn cell_errors<B: CodecBackend>(codec: Codec) {
    let (none, plain) = code::<B>(codec, Cells::None);
    let (all, all_stream) = code::<B>(codec, Cells::All);
    let (even, even_stream) = code::<B>(codec, Cells::EvenRows);
    assert!(
        plain == all_stream && plain == even_stream,
        "{codec:?}: measuring moved the stream"
    );
    assert!(none.iter().all(|(_, cells)| cells.is_none()), "{codec:?}");
    assert_eq!(all.len(), FRAMES);
    let cols = WIDTH / 8;
    let mut compared = 0;
    for ((mse, all_cells), (_, even_cells)) in all.iter().zip(&even) {
        let all_cells = all_cells.as_ref().expect("every cell asked for");
        let even_cells = even_cells.as_ref().expect("even rows asked for");
        // Every cell of an unpadded picture: the encoder's luma MSE (where
        // it measures one: not on a disposable picture).
        let sum: u64 = all_cells.iter().map(|&(_, e)| u64::from(e)).sum();
        let mean = sum as f64 / (all_cells.len() as f64 * CELL_SAMPLES);
        if let Some(mse) = mse {
            assert!(
                (mean - mse).abs() <= 1e-9 * mse.max(1.),
                "{codec:?}: {mean} vs {mse}"
            );
            compared += 1;
        }
        // The even rows: the same errors, the odd rows unmeasured.
        for (cell, (&(measured, error), &(_, full))) in even_cells.iter().zip(all_cells).enumerate()
        {
            let asked = (cell / cols).is_multiple_of(2);
            assert_eq!(measured, asked, "{codec:?} {cell}");
            assert_eq!(error, if asked { full } else { 0 }, "{codec:?} {cell}");
        }
    }
    assert!(compared > 0, "{codec:?}: no picture MSE to compare with");
}

#[test]
fn a_controller_gets_the_cells_it_names_on_h264() {
    cell_errors::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn a_controller_gets_the_cells_it_names_on_hevc() {
    cell_errors::<nc_hevc::HevcBackend>(Codec::Hevc);
}
