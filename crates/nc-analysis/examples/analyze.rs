//! Run the analysis pipeline over a raw I420 clip and report per-stage time.
//!
//! ```text
//! cargo run --release -p nc-analysis --example analyze -- \
//!     clip.yuv WIDTH HEIGHT [--frames N] [--verbose]
//! ```
//!
//! For meaningful timings pin to one core (`taskset -c 3 ...`). Timings are
//! wall clock per stage, summed over frames 2..N (frame 1 has no motion).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::BufReader;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use nc_analysis::{Analyzer, FrameAnalysis, Stage, StageTimer};
use nc_common::{Picture, yuv};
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
    verbose: bool,
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: analyze clip.yuv WIDTH HEIGHT [--frames N] [--verbose]";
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
        verbose: false,
    };
    let mut rest = raw[3..].iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--frames" => args.frames = number(rest.next().ok_or(usage)?)?,
            "--verbose" => args.verbose = true,
            other => return Err(format!("unknown argument '{other}'\n{usage}")),
        }
    }
    Ok(args)
}

fn summary_line(index: usize, a: &FrameAnalysis) -> String {
    let mut line = format!(
        "frame {index:4}: static {:5.1}%  noise {:4.2}",
        100.0 * a.pre.static_fraction,
        a.pre.noise_sigma
    );
    if let Some(m) = &a.motion {
        let cells = m.fine.cells();
        let mean_sad =
            cells.iter().map(|b| f64::from(b.sad)).sum::<f64>() / cells.len() as f64 / 64.0;
        let _ = write!(
            line,
            "  sad/px {mean_sad:5.2}  global ({:+6.1},{:+6.1}) zoom {:+.4} inliers {:3.0}%  scene-cut {:4.2}",
            m.global.tx,
            m.global.ty,
            m.global.zoom,
            100.0 * m.global.inlier_fraction,
            m.scene_cut_score
        );
    }
    line
}

fn run(args: &Args) -> Result<(), String> {
    let file = File::open(&args.path).map_err(|e| format!("{}: {e}", args.path))?;
    let mut reader = BufReader::new(file);
    let mut picture = Picture::new(args.width, args.height, 0).map_err(|e| e.to_string())?;
    let dsp = Dsp::new();
    let mut analyzer = Analyzer::new(args.width, args.height, dsp).map_err(|e| e.to_string())?;
    let mut clock = WallClock::default();
    let mut frames = 0;
    while frames < args.frames
        && yuv::read_frame(&mut reader, &mut picture).map_err(|e| e.to_string())?
    {
        if frames == 1 {
            // Time only frames with motion analysis.
            clock.totals.clear();
        }
        let analysis = analyzer.analyze_timed(&picture, &mut clock);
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
