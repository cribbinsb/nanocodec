//! CLI bitrate/VBV options; omitted bitrate preserves the fixed-QP path.
use nc_encoder::RateControlConfig;

const RATE_FLAGS: &[&str] = &[
    "--buffer-ms",
    "--peak-bitrate",
    "--min-qp",
    "--max-qp",
    "--max-qp-step",
    "--rate-log",
    "--frame-drop",
];

fn value<'a>(args: &'a [String], flag: &str) -> Result<Option<&'a str>, String> {
    let Some(index) = args.iter().position(|arg| arg == flag) else {
        return Ok(None);
    };
    args.get(index + 1)
        .map(String::as_str)
        .filter(|value| !value.starts_with("--"))
        .map(Some)
        .ok_or_else(|| format!("missing value after {flag}"))
}

fn bitrate(value: &str, flag: &str) -> Result<u64, String> {
    let kbps: f64 = value.parse().map_err(|_| format!("bad {flag}: {value}"))?;
    let bps = kbps * 1000.0;
    if !bps.is_finite() || !(1.0..=1_000_000_000.0).contains(&bps) {
        return Err(format!("{flag} must be positive and at most 1000000 kbps"));
    }
    Ok(bps.round() as u64)
}

fn number(args: &[String], flag: &str) -> Result<Option<u32>, String> {
    value(args, flag)?
        .map(|value| value.parse().map_err(|_| format!("bad {flag}: {value}")))
        .transpose()
}

pub(super) fn parse(args: &[String]) -> Result<Option<RateControlConfig>, String> {
    let Some(target) = value(args, "--bitrate")? else {
        if let Some(flag) = RATE_FLAGS
            .iter()
            .find(|flag| args.iter().any(|arg| arg == **flag))
        {
            return Err(format!("{flag} requires --bitrate"));
        }
        return Ok(None);
    };
    let _ = value(args, "--rate-log")?;
    let mut config = RateControlConfig::new(bitrate(target, "--bitrate")?);
    if let Some(buffer_ms) = number(args, "--buffer-ms")? {
        config.buffer_ms = buffer_ms;
    }
    config.peak_bps = value(args, "--peak-bitrate")?
        .map(|value| bitrate(value, "--peak-bitrate"))
        .transpose()?;
    config.min_quantizer = number(args, "--min-qp")?;
    config.max_quantizer = number(args, "--max-qp")?;
    config.max_step = number(args, "--max-qp-step")?;
    config.frame_drop = args.iter().any(|arg| arg == "--frame-drop");
    Ok(Some(config))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }
    #[test]
    fn fixed_quantizer_remains_unconfigured_and_rate_options_are_explicit() {
        assert!(parse(&args(&["--qp", "32"])).unwrap().is_none());
        for input in [
            vec!["--buffer-ms", "500"],
            vec!["--rate-log", "x.csv"],
            vec!["--bitrate"],
            vec!["--bitrate", "NaN"],
            vec!["--bitrate", "0"],
            vec!["--bitrate", "-1"],
            vec!["--bitrate", "200", "--max-qp", "no"],
        ] {
            assert!(parse(&args(&input)).is_err());
        }
        let config = parse(&args(&[
            "--bitrate",
            "123.5",
            "--peak-bitrate",
            "250",
            "--buffer-ms",
            "750",
            "--min-qp",
            "12",
            "--max-qp",
            "48",
            "--max-qp-step",
            "3",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(config.target_bps, 123_500);
        assert_eq!(config.peak_bps, Some(250_000));
        assert_eq!(config.buffer_ms, 750);
        assert_eq!(config.min_quantizer, Some(12));
        assert_eq!(config.max_quantizer, Some(48));
        assert_eq!(config.max_step, Some(3));
    }
}
