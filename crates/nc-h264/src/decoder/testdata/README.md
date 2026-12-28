Streams for `../tests.rs`, coded by x264 from FFmpeg's `testsrc2` pattern (64x64, 18 pictures, 5 a second):

    x264 --threads 1 --open-gop --keyint 6 --min-keyint 6 --no-scenecut --crf 42 --bframes 3 --b-adapt 0 --b-pyramid normal

`open_group_mbaff.264` adds `--tff`. The encoder's text message (SEI type 5) is removed.
