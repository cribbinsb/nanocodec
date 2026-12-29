# Recordings that are read at any moment

Most stored camera video is never watched from the start. Someone, or a program, asks for the picture at 14:32:07 or for the
ten seconds around it. This page says how to record so that those requests are cheap and the files stay small, and how to
take stills and clips from the result without coding anything again.

- [When to use it](#when-to-use-it)
- [How it works](#how-it-works)
- [Record](#record)
- [Take a still](#take-a-still)
- [Cut a clip](#cut-a-clip)
- [What plays such a clip](#what-plays-such-a-clip)
- [What it saves](#what-it-saves)
- [Limits](#limits)

## When to use it

Decoding can begin only at a key frame, so a recording normally has one every second or few: with less, reaching a picture
means decoding many others first. Keys are the dearest pictures, and on a still scene they are most of the file. *Anchors*
let keys be rare and still keep every picture close.

| Use | Fits? |
|---|---|
| Surveillance or other fixed cameras, kept for days and searched now and then | Yes: the largest gain |
| Video that a program or an AI model looks into later, as stills or short clips | Yes |
| Scrubbing and thumbnails in a player that takes packets from your own code | Yes |
| Cutting evidence or highlights out of a long recording without a second encode | Yes, with an MP4 player that follows edit lists |
| Body-worn, handheld or vehicle cameras | About level: the view soon stops resembling the key |
| Files read from the start, or sought in by an ordinary player | No: such a player only seeks to keys, and those are now rare |
| Live streaming at a set bitrate | No: use the defaults |

## How it works

- A **key** stands alone.
- An **anchor** is an ordinary inter picture that reads the last key and nothing else, and nothing after it reads anything
  between the two.
- Every **other** picture reads the pictures before it, back to the last anchor, and may read the key.

To show picture 47 below, a reader decodes the key (0), the anchor (40) and 41 to 47: 9 pictures, not 48.

```
0    1 ... 19   20   21 ... 39   40   41 ... 46   47
key             anchor           anchor           wanted
^                                ^    ^^^^^^^^^   ^
```

The encoder decides where anchors go for as long as the stream runs. Once the least spacing has passed, it measures each new
picture against the picture before it, against the key, and alone:

- **Little has changed since the key:** an anchor costs next to nothing, so it comes at the least spacing.
- **The picture moves:** an anchor would cost much more than an ordinary picture, so it waits, at most until the greatest
  spacing. Something that passes the camera is waited out.
- **The scene is new:** the old key is no use any more, so a new key is coded there. The worst a changed scene costs is that
  one key. If the change comes right after a key it can take until the greatest spacing.
- **The light changes slowly:** once the key's age has cost its anchors as much as a key, it is renewed.

**Two levels** (`ltr.anchor_levels=2`) bound the wait much more tightly. Anchors then come at the greatest spacing, and *small
anchors* fill the gaps at the least spacing. A small anchor reads the last anchor and nothing else, so it costs less than one
that reads the older key. To show picture 47, with 5 and 20 as the spacings, a reader decodes the key (0), the anchor (40), the
small anchor (45), 46 and 47: 5 pictures.

It works in all six codecs, is off by default, and needs nothing from the decoder: the streams are standard ones.

## Record

At 5 pictures a second, a key at most every 16 seconds and anchors 1 to 4 seconds apart:

```sh
nanocodec encode --codec av1 --preset faster --input camera.yuv --width 1280 --height 720 --fps 5 --frames 9000 \
  --quality 120 --max-bitrate 2000 --intra-period 80 \
  --param ltr.anchor_interval=5 --param ltr.anchor_max_interval=20 \
  --anchor-log marks.csv --output camera.ivf
```

| Setting | Meaning |
|---|---|
| `ltr.anchor_interval` | Least pictures between anchors; 0 (the default) is no anchors |
| `ltr.anchor_max_interval` | Most pictures between anchors. It bounds the wait for any picture. 0 (the default) is four times the least; equal to the least gives a fixed spacing |
| `ltr.anchor_levels` | 2 fills the gaps with small anchors, `ltr.anchor_interval` apart. 1 is the default. With 5 and 20, no picture needs more than 7 decoded, against 21 |
| `--intra-period` | Most pictures between keys, at most 255 with anchors |
| `--quality`, `--max-bitrate` | Hold a quality instead of a bitrate, under a ceiling. The better mode for recordings: a set bitrate gains little from anchors |
| `--anchor-log` | A CSV of the keys (`key`), anchors (`anchor`) and small anchors (`small_anchor`), by input picture |

**Keep the marks.** The stream does not say which pictures are anchors. In Rust they are `FrameMetadata::anchor` and `FrameMetadata::small_anchor`; with the
command line, `--anchor-log`. The C API can turn anchors on but does not give the marks yet.

**Keep the index.** For each packet store its place and size in the file, its time, and whether it is a key, an anchor, a
small anchor or none of these. A reader that takes a small anchor for an ordinary picture is still right, only slower; one that
takes it for an anchor shows wrong pictures. An input that is like the one before may give no packet at all: the picture before stays on show.

## Take a still

In Rust, `mux::Clip::cut` names the packets and `Decoder::push_unshown` decodes those that are only needed for others,
skipping work that nothing depends on:

```rust
let clip = Clip::cut(&index, time, time).ok_or("no key before that moment")?;
let mut decoder = Decoder::new(Codec::Av1)?;
for at in clip.packets() {
    if index[at].pts == clip.start {
        decoder.push(&packets[at].data, index[at].pts)?;
    } else {
        decoder.push_unshown(&packets[at].data)?;
    }
    while let Some(picture) = decoder.next_picture() {
        // The picture on show at `time`.
    }
}
```

With any other decoder, give it the same packets in the same order and keep the picture with the wanted time. The whole
program is [`stored_clip.rs`](../crates/nanocodec/examples/stored_clip.rs)
(`cargo run --release -p nanocodec --example stored_clip out.mp4`).

## Cut a clip

A clip is a copy of packets: the key, the last anchor before its first picture, the last small one after that, and everything from there to its end. The
pictures before the first wanted one have to be decoded but not shown. MP4 has a standard way to say so, the edit list:

```rust
let clip = Clip::cut(&index, from, to).ok_or("no key before the clip")?;
let mut movie = Movie::new(video_track);
movie.start = Some(clip.start); // earlier pictures are decoded, not shown
let mut file = FileWriter::new(output, Container::Mp4, movie)?;
for at in clip.packets() {
    file.write_video(&packet(at))?; // its data, its own time, whether it is a key
}
file.finish(clip.end.unwrap_or(recording_end))?;
```

A clip may run over any number of keys. `Clip` works for streams without anchors too: it then takes everything from the last
key on. There is no command for this in the command-line tool yet.

## What plays such a clip

| Reader | A clip that begins between two keys |
|---|---|
| Your own code with any decoder | Right, if it leaves out pictures timed before `clip.start` |
| FFmpeg, whole MP4 | Right |
| FFmpeg, fragmented MP4 | Gives the hidden pictures too, with times below 0 |
| Chrome (154), whole MP4 | Right in H.264, AV1 and VP9, with and without anchors; on our Linux machine it plays no HEVC or VVC |
| Firefox (150) | Shows the hidden pictures first |
| Media Source Extensions | Lose the hidden pictures, the key among them: begin such a clip at a key |
| Matroska, WebM | Have no edit list: the writer refuses |

A service you do not control may ignore edit lists. Try one clip first; if it shows an old picture at the beginning, begin the
clip at a key or code it again for that service.

VP9 only: FFmpeg leaves out the first picture of a clip where that is a repeat of a hidden one (a packet of a few bytes).

## What it saves

24 camera clips of 40 seconds at 5 pictures a second: 12 fixed cameras, 5 crowds, 7 body-worn. Bits at equal quality
(BD-rate on PSNR) against the same encoder with a key every 4 seconds, at a fixed quantizer; "decoded" is the pictures decoded
to show one at a random moment, on average and at most.

| Key every, anchors | Decoded | AV1 `faster` | AV1 `medium` | H.264 `veryfast` |
|---|---|---|---|---|
| 4 s, none | 10.4, 20 | 0 | 0 | 0 |
| 16 s, none | 36.3, 80 | -22.1 % | -18.7 % | -17.2 % |
| 16 s, every 1 s | 3.9, 6 | -15.0 % | -12.5 % | -9.4 % |
| 16 s, 1 to 2 s | 4.3, 11 | -15.8 % | -12.7 % | -9.2 % |
| **16 s, 1 to 4 s** | **5.8, 21** | **-19.0 %** | **-15.8 %** | **-11.7 %** |
| 32 s, 1 to 4 s | 6.2, 21 | -20.8 % | -17.1 % | -12.3 % |
| 16 s, every 4 s, small every 1 s | 4.4, 7 | -18.0 % | -13.9 % | -10.6 % |
| **32 s, every 4 s, small every 1 s** | **4.5, 7** | **-19.8 %** | **-15.1 %** | **-10.5 %** |

**Which to choose:** two levels if stills must come quickly, or are taken often: a third of the decoding at worst for 1 to 2 %
more bits. One level if size matters most, or the cameras are body-worn, where small anchors cost 3 to 5 % more.

By kind of camera, 16 s keys and anchors 1 to 4 s apart:

| | Fixed | Crowd | Body-worn |
|---|---|---|---|
| AV1 `faster` | -30.7 % | -15.9 % | -1.1 % |
| AV1 `medium` | -27.9 % | -12.9 % | +2.8 % |
| H.264 `veryfast` | -21.7 % | -5.4 % | +0.9 % |
| AV1 `faster`, two levels | -31.4 % | -16.2 % | +3.8 % |
| AV1 `medium`, two levels | -27.7 % | -11.3 % | +8.1 % |
| H.264 `veryfast`, two levels | -21.1 % | -6.4 % | +4.3 % |

By rate mode, the same setting against 4 s keys in the same mode:

| | AV1 `faster` | H.264 `veryfast` |
|---|---|---|
| Held quality (`--quality`) | -15.2 % (body-worn +1.9 %) | -13.2 % (body-worn +0.1 %) |
| Set bitrate, 30 s buffer | -2.1 % (worst clip +8 %) | -1.1 % (worst clip +14 %) |
| Held quality, two levels | -14.2 % (body-worn +7.1 %) | -12.1 % (body-worn +3.5 %) |
| Set bitrate, 30 s buffer, two levels | -2.9 % (worst clip +11 %) | -2.9 % (worst clip +15 %) |

**CPU:** on a shared, busy machine, so roughly: AV1 `faster` took 9 % less than with a key every 4 seconds and H.264
`veryfast` 4 % more. Without anchors the encoder does no extra work.

**Read these with care.** The settings inside the encoder were chosen on these same clips, so expect somewhat less on others.
Only PSNR was measured, only at 5 pictures a second, and only AV1 and H.264; the other codecs are tested for correctness.
Every figure, what else was tried, and the tools to repeat it: [the record](analysis/stored-video-2026-12-26.md).

## Limits

- Keys at most 255 pictures apart (51 seconds at 5 a second).
- Not together with long-term references for loss recovery (`--ltr-interval`) or with intra refresh.
- With `structure.delay_frames=1` a clip can end one picture late. At 5 pictures a second that delay gained nothing.
- AV2 can be recorded and read this way, but has no MP4 mapping yet.
