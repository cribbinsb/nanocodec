//! Run the analysis pipeline over a raw I420 clip and report per-stage time.
//!
//! ```text
//! cargo run --release -p nanocodec-analysis --example analyze -- \
//!     clip.yuv WIDTH HEIGHT [--frames N] [--gate-cell 0|8|16|64] [--gate-scale X]
//!     [--verbose]
//! ```
//!
//! `--gate-cell` picks what the zero-vector gates judge (`GateCell::from_side`)
//! and `--gate-scale` multiplies their thresholds; `--verbose` prints the
//! frame-level values per frame. No encoder runs: each frame stands for its
//! own reconstruction (`SourceChain`).
//!
//! For meaningful timings pin to one core (`taskset -c 3 ...`). Timings are
//! wall clock per stage, summed over frames 2..N (frame 1 has no motion).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::BufReader;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use nc_analysis::motion::{GateCell, SearchConfig};
use nc_analysis::{Analyzer, FrameAnalysis, FrameLink, SourceChain, Stage, StageTimer};
use nc_common::Picture;
use nc_common::yuv;
use nc_dsp::Dsp;

/// Accumulates wall time per stage.
#[derive(Default)]
struct WallClock {
    started: HashMap<Stage, Instant>,
    totals: HashMap<Stage, Duration>,
}

impl StageTimer for WallClock {
    fn begin(&mut self, stage: Stage) {
        self.started.insert(stage, Instant::now());
    }

    fn end(&mut self, stage: Stage) {
        let elapsed = self.started[&stage].elapsed();
        *self.totals.entry(stage).or_default() += elapsed;
    }
}

struct Args {
    path: String,
    width: usize,
    height: usize,
    frames: usize,
    gate_cell: GateCell,
    /// Multiple of the default zero-vector gate thresholds.
    gate_scale: f32,
    verbose: bool,
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: analyze clip.yuv WIDTH HEIGHT [--frames N] [--gate-cell 0|8|16|64] [--gate-scale X] [--verbose]";
    if raw.len() < 3 {
        return Err(usage.into());
    }
    let number = |s: &str| {
        s.parse::<usize>()
            .map_err(|_| format!("bad number '{s}'\n{usage}"))
    };
    let mut args = Args {
        path: raw[0].clone(),
        width: number(&raw[1])?,
        height: number(&raw[2])?,
        frames: usize::MAX,
        gate_cell: GateCell::default(),
        gate_scale: 1.0,
        verbose: false,
    };
    let mut rest = raw[3..].iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--frames" => args.frames = number(rest.next().ok_or(usage)?)?,
            "--gate-cell" => {
                args.gate_cell = GateCell::from_side(number(rest.next().ok_or(usage)?)? as f32);
            }
            "--gate-scale" => {
                args.gate_scale = rest
                    .next()
                    .ok_or(usage)?
                    .parse()
                    .map_err(|_| usage.to_owned())?;
            }
            "--verbose" => args.verbose = true,
            other => return Err(format!("unknown argument '{other}'\n{usage}")),
        }
    }
    Ok(args)
}

fn summary_line(index: usize, a: &FrameAnalysis) -> String {
    let mut line = format!(
        "frame {index:4}: static {:5.1}%  noise {:4.2}  variance {:8.2}  still {:5.1}%",
        100.0 * a.scene().static_share(),
        a.scene().noise_sigma().unwrap(),
        a.pre().mean_variance(),
        100.0 * a.scene().still().unwrap().fraction
    );
    let scene = a.scene();
    if let (Some(residual), Some(compensable), Some(camera)) = (
        scene.noisy_still_residual(),
        scene.compensable_share(),
        scene.camera_motion(),
    ) {
        let _ = write!(
            line,
            "  sad/px {residual:5.2}  compensable {compensable:4.2}  global ({:+6.1},{:+6.1}) zoom {:+.4}",
            camera.tx, camera.ty, camera.zoom,
        );
    }
    line
}

fn run(args: &Args) -> Result<(), String> {
    let file = File::open(&args.path).map_err(|e| format!("{}: {e}", args.path))?;
    let mut reader = BufReader::new(file);
    let dsp = Dsp::new();
    let analyzer = Analyzer::new(args.width, args.height, dsp).map_err(|e| e.to_string())?;
    let mut chain = SourceChain::new(analyzer);
    let mut frame = Picture::new(args.width, args.height, 0).map_err(|e| e.to_string())?;
    let mut search = SearchConfig::default();
    search.gates.cell = args.gate_cell;
    search.gates.static_per_pixel *= args.gate_scale;
    search.gates.one_position_per_pixel *= args.gate_scale;
    search.gates.skip_hme_per_pixel *= args.gate_scale;
    chain.analyzer_mut().set_search_config(search);
    let mut clock = WallClock::default();
    let mut sad_8x8_total = 0.0;
    let mut frames = 0;
    while frames < args.frames
        && yuv::read_frame(&mut reader, &mut frame).map_err(|e| e.to_string())?
    {
        if frames == 1 {
            // Time only frames with motion analysis.
            clock.totals.clear();
        }
        let analysis = chain
            .analyze_timed(&frame, FrameLink::PREVIOUS, &mut clock)
            .map_err(|e| e.to_string())?;
        if let Some(m) = analysis.motion() {
            sad_8x8_total += m
                .residual()
                .fine()
                .unwrap()
                .cells()
                .iter()
                .map(|b| f64::from(b.sad().luma()))
                .sum::<f64>();
        }
        if args.verbose {
            println!("{}", summary_line(frames, analysis));
        }
        frames += 1;
    }
    let timed_frames = frames.saturating_sub(1).max(1) as f64;
    println!(
        "{frames} frames {}x{} on {} ({}); ms/frame over frames 2..{frames}:",
        args.width,
        args.height,
        dsp.isa(),
        args.path
    );
    let mut total = 0.0;
    for stage in Stage::ALL {
        let ms = clock
            .totals
            .get(&stage)
            .map_or(0.0, |d| d.as_secs_f64() * 1e3)
            / timed_frames;
        total += ms;
        println!("  {:<14} {ms:7.3}", format!("{stage:?}"));
    }
    println!("  {:<14} {total:7.3}", "total");
    println!(
        "final 8x8 SAD per frame {:.0} ({:.3}/px): the search-quality measure",
        sad_8x8_total / timed_frames,
        sad_8x8_total / timed_frames / (args.width * args.height) as f64
    );
    Ok(())
}

fn main() -> ExitCode {
    match parse_args().and_then(|args| run(&args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
