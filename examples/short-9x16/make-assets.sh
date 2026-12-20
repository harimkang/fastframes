#!/bin/sh
# Generates the media of the example short with FFmpeg's built-in test
# sources, so nothing copyrighted is needed:
#
#   assets/clip-a.mp4   testsrc2 pattern, 1080x1920, 30 fps, 6 s, 330 Hz tone
#   assets/clip-b.mp4   SMPTE bars, 1080x1920, 30 fps, 6 s, 440 Hz tone
#   assets/music.m4a    a quiet A major chord, 10 s
#
# Usage: ./make-assets.sh [output directory]   (default: assets/ next to this script)
set -eu

here=$(cd "$(dirname "$0")" && pwd)
out=${1:-"$here/assets"}
mkdir -p "$out"

if ! command -v ffmpeg >/dev/null 2>&1; then
    echo "make-assets.sh: ffmpeg was not found on PATH; install FFmpeg 4.4 or later" >&2
    exit 1
fi

ff() {
    ffmpeg -hide_banner -loglevel error -nostdin -y "$@"
}

video() {
    # $1 = lavfi video source, $2 = tone frequency, $3 = output file
    ff -f lavfi -i "$1" \
        -f lavfi -i "sine=frequency=$2:sample_rate=48000:duration=6" \
        -map 0:v -map 1:a \
        -c:v libx264 -preset veryfast -pix_fmt yuv420p -g 30 \
        -c:a aac -b:a 128k -af "volume=0.5" \
        -shortest "$3"
}

video "testsrc2=size=1080x1920:rate=30:duration=6" 330 "$out/clip-a.mp4"
video "smptebars=size=1080x1920:rate=30:duration=6,hue=h=200" 440 "$out/clip-b.mp4"

ff -f lavfi \
    -i "aevalsrc=0.06*sin(2*PI*220*t)+0.05*sin(2*PI*277.18*t)+0.04*sin(2*PI*329.63*t):sample_rate=48000:duration=10" \
    -c:a aac -b:a 128k "$out/music.m4a"

echo "wrote $out/clip-a.mp4, $out/clip-b.mp4 and $out/music.m4a"
