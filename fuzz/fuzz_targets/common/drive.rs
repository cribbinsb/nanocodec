//! One function per decoder: the decode paths of one fuzz input (layout in
//! `mod.rs`), shared by the libFuzzer targets and the native/WASM replay
//! tool (`fuzz/replay`).

use nc_encoder::Codec;

use super::{Mode, framing};

/// Drive the public H.264 decoder through the browser, C API and command-line entry points.
pub fn h264(data: &[u8]) {
    let Some((config, data)) = super::config(data) else {
        return;
    };
    super::read_facts(&mut nc_h264::PacketParser::default(), config, data);
    let mut decoder = nc_h264::Decoder::new();
    decoder.set_limits(config.limits);
    match config.mode {
        Mode::Browser => {
            for (at, packet) in super::packets(data).enumerate() {
                decoder.set_wanted(config.wants(at));
                if decoder.decode_shown(packet).is_ok() {
                    super::read_shown(decoder.shown());
                }
            }
        }
        Mode::CApi => {
            for packet in super::packets(data) {
                if let Ok(picture) = decoder.decode(packet) {
                    super::read_picture(&picture);
                }
            }
        }
        Mode::Cli | Mode::CliAllLayers => {
            let read = |decoder: &mut nc_h264::Decoder| {
                while let Some(frame) = decoder.next_output() {
                    super::read_decoded(&frame);
                }
            };
            let _ = framing::read_nal_units(&mut &data[..], |nal| {
                decoder.push_nal(nal).map_err(|e| e.to_string())?;
                read(&mut decoder);
                Ok(())
            });
            decoder.flush();
            read(&mut decoder);
        }
    }
}

/// Drive the public HEVC decoder through the browser, C API and command-line entry points.
pub fn hevc(data: &[u8]) {
    let Some((config, data)) = super::config(data) else {
        return;
    };
    super::read_facts(&mut nc_hevc::PacketParser::default(), config, data);
    let mut decoder = nc_hevc::Decoder::new();
    decoder.set_limits(config.limits);
    match config.mode {
        Mode::Browser => {
            for (at, packet) in super::packets(data).enumerate() {
                decoder.set_wanted(config.wants(at));
                if decoder.decode_shown(packet).is_ok() {
                    super::read_shown(decoder.shown());
                }
            }
        }
        Mode::CApi => {
            for packet in super::packets(data) {
                if let Ok(picture) = decoder.decode(packet) {
                    super::read_picture(&picture);
                }
            }
        }
        Mode::Cli | Mode::CliAllLayers => {
            let drain = |decoder: &mut nc_hevc::Decoder| {
                while let Some(frame) = decoder.next_output() {
                    super::read_decoded(&frame);
                }
            };
            let result = framing::read_nal_units(&mut &data[..], |nal| {
                decoder.push_nal(nal).map_err(|e| e.to_string())?;
                drain(&mut decoder);
                Ok(())
            });
            if result.is_ok() && decoder.flush().is_ok() {
                drain(&mut decoder);
            }
        }
    }
}

/// Drive the public VVC decoder through the browser, packet and command-line entry points.
pub fn vvc(data: &[u8]) {
    let Some((config, data)) = super::config(data) else {
        return;
    };
    super::read_facts(&mut nc_vvc::PacketParser::default(), config, data);
    let mut decoder = nc_vvc::Decoder::new();
    decoder.set_limits(config.limits);
    match config.mode {
        Mode::Browser => {
            for (at, packet) in super::packets(data).enumerate() {
                decoder.set_wanted(config.wants(at));
                if decoder.decode_shown(packet).is_ok() {
                    super::read_shown(decoder.shown());
                }
            }
        }
        Mode::CApi => {
            for packet in super::packets(data) {
                if let Ok(picture) = decoder.decode(packet) {
                    super::read_picture(&picture);
                }
            }
        }
        Mode::Cli | Mode::CliAllLayers => {
            let drain = |decoder: &mut nc_vvc::Decoder| {
                while let Some(frame) = decoder.next_output() {
                    super::read_decoded(&frame);
                }
            };
            let result = framing::read_nal_units(&mut &data[..], |nal| {
                if decoder.push_nal_shown(nal).map_err(|e| e.to_string())? {
                    super::read_shown(Some(decoder.shown().expect("a decoded picture is shown")));
                }
                drain(&mut decoder);
                Ok(())
            });
            if result.is_ok() && decoder.flush().is_ok() {
                drain(&mut decoder);
            }
        }
    }
}

/// Drive the public AV1 decoder through the browser, C API and command-line (IVF) entry points.
pub fn av1(data: &[u8]) {
    let Some((config, data)) = super::config(data) else {
        return;
    };
    super::read_facts(&mut nc_av1::PacketParser::default(), config, data);
    let mut decoder = nc_av1::Decoder::new();
    decoder.set_limits(config.limits);
    decoder.set_film_grain(!config.leave_out);
    if decoder.set_operating_point(config.operating_point).is_err() {
        return;
    }
    match config.mode {
        Mode::Browser => {
            for (at, packet) in super::packets(data).enumerate() {
                if !config.wants(at) {
                    let _ = decoder.decode_unshown(packet);
                    continue;
                }
                if decoder.decode_shown(packet).is_ok() {
                    super::read_shown(decoder.shown());
                }
            }
        }
        Mode::CApi => {
            for packet in super::packets(data) {
                if let Ok(Some(picture)) = decoder.decode_optional(packet) {
                    super::read_picture(&picture);
                }
            }
        }
        Mode::Cli | Mode::CliAllLayers => {
            let all_layers = config.mode == Mode::CliAllLayers;
            let _ = framing::read_ivf(&mut &data[..], |header, frame| {
                if framing::ivf_fourcc(Codec::Av1).is_none_or(|fourcc| header.fourcc() != fourcc) {
                    return Err("IVF codec identifier disagrees with the codec".into());
                }
                if all_layers {
                    for (picture, _) in decoder
                        .decode_all_layers(frame.packet)
                        .map_err(|e| e.to_string())?
                    {
                        super::read_picture(&picture);
                        decoder.recycle(picture);
                    }
                } else if decoder
                    .decode_any_depth(frame.packet)
                    .map_err(|e| e.to_string())?
                {
                    super::read_shown_frame(
                        decoder.shown_frame().expect("a decoded picture is shown"),
                    );
                }
                Ok(())
            });
        }
    }
}

/// Drive the public VP9 decoder through the browser, C API and command-line (IVF, superframe) entry points.
pub fn vp9(data: &[u8]) {
    let Some((config, data)) = super::config(data) else {
        return;
    };
    super::read_facts(&mut nc_vp9::PacketParser::default(), config, data);
    let mut decoder = nc_vp9::Decoder::new();
    decoder.set_limits(config.limits);
    decoder.set_base_only(config.operating_point > 0);
    match config.mode {
        Mode::Browser => {
            for (at, packet) in super::packets(data).enumerate() {
                if !config.wants(at) {
                    let _ = decoder.decode_unshown(packet);
                    continue;
                }
                if decoder.decode_shown(packet).is_ok() {
                    super::read_shown(decoder.shown());
                }
            }
        }
        Mode::CApi => {
            for packet in super::packets(data) {
                if let Ok(picture) = decoder.decode(packet) {
                    super::read_picture(&picture);
                }
            }
        }
        Mode::Cli | Mode::CliAllLayers => {
            let all_layers = config.mode == Mode::CliAllLayers;
            let _ = framing::read_ivf(&mut &data[..], |header, frame| {
                if framing::ivf_fourcc(Codec::Vp9).is_none_or(|fourcc| header.fourcc() != fourcc) {
                    return Err("IVF codec identifier disagrees with the codec".into());
                }
                if all_layers {
                    for layer in decoder
                        .decode_all_layers(frame.packet)
                        .map_err(|e| e.to_string())?
                    {
                        super::read_window(&layer.picture, (0, 0), (layer.width, layer.height));
                        decoder.recycle(layer.picture);
                    }
                } else if decoder
                    .decode_kept(frame.packet)
                    .map_err(|e| e.to_string())?
                {
                    match decoder.shown_vp9_frame().expect("a kept frame is shown") {
                        nc_vp9::ShownVp9Frame::Eight(picture, size) => {
                            super::read_window(picture, (0, 0), size);
                        }
                        nc_vp9::ShownVp9Frame::High(picture, size, _) => {
                            super::read_window(picture, (0, 0), size);
                        }
                    }
                }
                Ok(())
            });
        }
    }
}

/// Drive the public AV2 decoder through the browser, packet and command-line (IVF) entry points.
pub fn av2(data: &[u8]) {
    let Some((config, data)) = super::config(data) else {
        return;
    };
    super::read_facts(&mut nc_av2::PacketParser::default(), config, data);
    let mut decoder = nc_av2::Decoder::default();
    decoder.set_limits(config.limits);
    match config.mode {
        Mode::Browser => {
            for (at, packet) in super::packets(data).enumerate() {
                decoder.set_wanted(config.wants(at));
                if decoder.decode_unit(packet).is_ok() && decoder.next_output() {
                    super::read_shown(decoder.shown());
                }
            }
        }
        Mode::CApi => {
            for packet in super::packets(data) {
                if let Ok(picture) = decoder.decode(packet) {
                    super::read_picture(&picture);
                }
            }
        }
        Mode::Cli | Mode::CliAllLayers => {
            // As the CLI: every picture each unit releases, then the hidden
            // frames still due at the end.
            let _ = framing::read_ivf(&mut &data[..], |header, frame| {
                if framing::ivf_fourcc(Codec::Av2).is_none_or(|fourcc| header.fourcc() != fourcc) {
                    return Err("IVF codec identifier disagrees with the codec".into());
                }
                decoder
                    .decode_unit(frame.packet)
                    .map_err(|e| e.to_string())?;
                while decoder.next_output() {
                    super::read_shown(Some(decoder.shown().expect("an output is shown")));
                }
                Ok(())
            });
            if decoder.flush().is_err() {
                return;
            }
            while decoder.next_output() {
                super::read_shown(Some(decoder.shown().expect("an output is shown")));
            }
        }
    }
}
