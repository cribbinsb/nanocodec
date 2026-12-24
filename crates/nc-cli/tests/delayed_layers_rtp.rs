//! Streams with spatial layers and a frame of delay over RTP (AV1, VP9): in every mode
//! and pattern a receiver decodes every unit exactly, its packets in order or swapped,
//! and AV1's Dependency Descriptors name the frames each one was predicted from, with
//! chains that cover them.
use std::collections::{BTreeMap, BTreeSet};

use nc_encoder::{Codec, CodecBackend, SentUnit, rtp_layer_frames, rtp_layer_structure};
use nc_rtp::dependency_descriptor::{DependencyDescriptor, Dti, TemplateStructure};
use nc_rtp::{
    Depacketizer, DepacketizerConfig, LayerStructure, Packetizer, PacketizerConfig, PayloadFormat,
    RtpPacket, UnitLayers,
};

use crate::delayed_features::STRUCTURES;
use crate::delayed_layers::{Coded, MODES, encoder};
use crate::delayed_repeats::picture_bytes;

/// Small, so that most frames take several packets.
const MTU: usize = 120;
const DESCRIPTOR_ID: u8 = 4;
/// Ticks of the RTP clock from one unit to the next.
const TICKS: u32 = 3000;

fn packets(codec: Codec, units: &[SentUnit], structure: &LayerStructure) -> Vec<Vec<Vec<u8>>> {
    let format = if codec == Codec::Av1 {
        PayloadFormat::Av1
    } else {
        PayloadFormat::Vp9
    };
    let mut sender = Packetizer::new(PacketizerConfig {
        mtu: MTU,
        dependency_descriptor_id: (codec == Codec::Av1).then_some(DESCRIPTOR_ID),
        ..PacketizerConfig::new(format)
    })
    .unwrap();
    let mut time = 0;
    let send = |unit: &SentUnit| {
        time += TICKS;
        let frames = rtp_layer_frames(unit);
        let layers = UnitLayers {
            structure,
            frames: &frames,
        };
        sender.packetize(&unit.data, time, Some(layers)).unwrap()
    };
    units.iter().map(send).collect()
}

/// The top layer's picture of every unit received.
fn received<'a>(codec: Codec, packets: impl Iterator<Item = &'a Vec<u8>>) -> Vec<Vec<u8>> {
    let format = if codec == Codec::Av1 {
        PayloadFormat::Av1
    } else {
        PayloadFormat::Vp9
    };
    let mut receiver = Depacketizer::new(DepacketizerConfig {
        dependency_descriptor_id: (codec == Codec::Av1).then_some(DESCRIPTOR_ID),
        ..DepacketizerConfig::new(format)
    });
    for packet in packets {
        receiver.push(packet).unwrap();
    }
    receiver.flush();
    let mut av1 = nc_av1::Decoder::new();
    let mut vp9 = nc_vp9::Decoder::new();
    let mut shown = Vec::new();
    while let Some(unit) = receiver.pop() {
        let picture = if codec == Codec::Av1 {
            av1.decode(&unit.frames.concat()).unwrap()
        } else {
            let frames: Vec<&[u8]> = unit.frames.iter().map(|f| &f[..]).collect();
            vp9.decode(&nc_vp9::pack_superframe(&frames)).unwrap()
        };
        shown.push(picture_bytes(&picture));
    }
    shown
}

/// The number of the frame sent that carries each layer picture coded, by the
/// encoder's number for it.
fn carriers(coded: &Coded) -> BTreeMap<u64, u64> {
    let mut carriers = BTreeMap::new();
    for unit in &coded.units {
        for frame in coded
            .frames
            .iter()
            .filter(|f| unit.codes.contains(&f.metadata.index))
        {
            for picture in &frame.layers {
                let sent = unit
                    .layers
                    .iter()
                    .find(|l| l.spatial_id == picture.spatial_id);
                carriers.insert(picture.picture_index, sent.unwrap().picture_index);
            }
        }
    }
    carriers
}

/// The frames each frame sent needs, from what the encoder predicted from.
fn needs(coded: &Coded) -> BTreeMap<u64, BTreeSet<u64>> {
    let carriers = carriers(coded);
    let mut needs: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for frame in &coded.frames {
        for picture in &frame.layers {
            let carrier = carriers[&picture.picture_index];
            let entry = needs.entry(carrier).or_default();
            entry.extend(picture.references.iter().map(|r| carriers[&r]));
            if picture.inter_layer_ref {
                let below =
                    |l: &&nc_encoder::LayerFrameMetadata| l.spatial_id + 1 == picture.spatial_id;
                let below = frame.layers.iter().find(below).unwrap();
                entry.insert(carriers[&below.picture_index]);
            }
        }
    }
    // A unit that only shows a picture needs it.
    for unit in coded
        .units
        .iter()
        .filter(|u| !u.codes.contains(&u.shows.index))
    {
        let anchor = coded
            .frames
            .iter()
            .find(|f| f.metadata.index == unit.shows.index);
        for layer in &unit.layers {
            let shown = anchor.unwrap().layers.iter();
            let mut shown = shown.filter(|l| l.spatial_id == layer.spatial_id);
            if let Some(shown) = shown.next() {
                let carrier = carriers[&shown.picture_index];
                needs
                    .entry(layer.picture_index)
                    .or_default()
                    .insert(carrier);
            }
        }
    }
    for (frame, needs) in &mut needs {
        needs.remove(frame);
    }
    needs
}

/// Every descriptor names what its frame needs, and whoever has all frames of the chain
/// that protects a decode target has all that its frames need.
fn check_descriptors(coded: &Coded, packets: &[Vec<Vec<u8>>], case: &str) {
    let needs = needs(coded);
    let mut structure: Option<TemplateStructure> = None;
    let mut chains: Vec<BTreeSet<u64>> = Vec::new();
    let mut described = 0;
    for packet in packets.iter().flatten() {
        let packet = RtpPacket::parse(packet).unwrap();
        let bytes = packet.extension(DESCRIPTOR_ID).unwrap();
        let descriptor = DependencyDescriptor::parse(bytes, structure.as_ref()).unwrap();
        if !descriptor.start_of_frame {
            continue;
        }
        if let Some(new) = &descriptor.structure {
            chains = vec![BTreeSet::new(); new.chains];
            structure = Some(new.clone());
        }
        let structure = structure.as_ref().unwrap();
        let frame = descriptor.resolve(structure).unwrap();
        let number = u64::from(descriptor.frame_number);
        assert_eq!(number, described, "{case}");
        described += 1;
        let named: BTreeSet<u64> = frame
            .fdiffs
            .iter()
            .map(|&d| number - u64::from(d))
            .collect();
        assert_eq!(named, needs[&number], "{case}: frame {number}");
        for (chain, &diff) in chains.iter_mut().zip(&frame.chain_fdiffs) {
            chain.extend((diff > 0).then(|| number - u64::from(diff)));
        }
        for (target, dti) in frame.dtis.iter().enumerate() {
            let chain = &chains[usize::from(structure.decode_target_protected_by[target])];
            assert!(
                *dti == Dti::NotPresent || named.is_subset(chain),
                "{case}: frame {number} needs {named:?}, target {target} has {chain:?}"
            );
        }
    }
    let sent: usize = coded.units.iter().map(|unit| unit.layers.len()).sum();
    assert_eq!(described, sent as u64, "{case}");
}

fn round_trips<B: CodecBackend>(codec: Codec) {
    for mode in MODES {
        for structure in STRUCTURES {
            let case = format!("{codec:?}, {mode:?}, {structure:?}");
            let mut encoder = encoder::<B>(codec, mode, structure, 0.);
            let coded = Coded::of(&mut encoder, |encoder, input, answer| {
                if input == 13 && answer.is_none() {
                    encoder.request_keyframe();
                }
            });
            let packets = packets(codec, &coded.units, &rtp_layer_structure(&encoder));
            if codec == Codec::Av1 {
                check_descriptors(&coded, &packets, &case);
            }
            let several = packets.iter().filter(|unit| unit.len() > 2).count();
            assert!(
                several > packets.len() / 4,
                "{case}: {several} units fragmented"
            );
            let expected = coded.units.iter().map(|unit| {
                let top = unit.layers.last().unwrap().spatial_id;
                &coded.pictures[&(unit.shows.input, top)]
            });
            let expected: Vec<&Vec<u8>> = expected.collect();
            // Every packet but one in turn arrives after the next one: each start of a
            // second frame comes before and after its neighbours.
            for swapped in [None, Some(0), Some(1)] {
                let mut order: Vec<&Vec<u8>> = packets.iter().flatten().collect();
                if let Some(from) = swapped {
                    let (pairs, _) = order[1 + from..].as_chunks_mut::<2>();
                    for pair in pairs {
                        pair.swap(0, 1);
                    }
                }
                let shown = received(codec, order.into_iter());
                assert_eq!(shown.len(), expected.len(), "{case}, swapped {swapped:?}");
                let wrong = (0..shown.len()).find(|&at| &shown[at] != expected[at]);
                assert_eq!(wrong, None, "{case}, swapped {swapped:?}");
            }
        }
    }
}

#[test]
fn av1_layers_arrive_over_rtp() {
    round_trips::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_layers_arrive_over_rtp() {
    round_trips::<nc_vp9::Vp9Backend>(Codec::Vp9);
}
