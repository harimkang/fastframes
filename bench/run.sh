#!/bin/sh
# Renders the benchmark scenes with fastframes (and optionally other tools)
# and prints a Markdown table of wall time, peak memory and frames per second.
#
# Usage:
#   bench/run.sh <fastframes binary> [name=command-template ...]
#
# A command template is run through `sh -c` once per scene. Placeholders:
#   {scene}   the scene name (shapes-9x16-5s, kinetic-16x9-4s, video-korean-9x16-6s,
#             expressive-9x16-6s)
#   {assets}  the absolute path of bench/assets (fonts, logo and the generated clip)
#   {out}     the output file to write
# Example:
#   bench/run.sh target/release/fastframes \
#     'other=/opt/other/bin/render /tmp/other-scenes/{scene}.json -o {out}'
#
# Environment:
#   RUNS       timed runs per tool and scene (default 5), interleaved across tools
#   SCENES     space-separated subset of scene names (default: all four)
#   FF_FLAGS   extra flags for `fastframes render` (for example `--workers 4`)
#   OWN_RSS    1 (default) adds one sampled run per tool and scene that tracks
#              the resident memory of the tool's own process, without FFmpeg
#
# Wall time and "peak RSS" come from /usr/bin/time (`-l` on macOS, `-f` on
# Linux). The kernel reports the largest resident set of the process and of
# the child processes it waited for, so with an FFmpeg encoder as a child
# that number is usually FFmpeg's. The sampled "own RSS" column polls `ps`
# every 20 ms (every second where `sleep` takes whole seconds only) and so
# can miss short peaks.

set -eu

if [ $# -lt 1 ]; then
    echo "usage: $0 <fastframes binary> [name=command-template ...]" >&2
    exit 2
fi

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
ff=$1
shift
case $ff in
    /*) ;;
    *) ff=$(pwd)/$ff ;;
esac
[ -x "$ff" ] || { echo "not an executable: $ff" >&2; exit 2; }

RUNS=${RUNS:-5}
SCENES=${SCENES:-"shapes-9x16-5s kinetic-16x9-4s video-korean-9x16-6s expressive-9x16-6s"}
FF_FLAGS=${FF_FLAGS:-}
OWN_RSS=${OWN_RSS:-1}

assets=$here/assets
work=$assets/work
mkdir -p "$work"

# Fonts and scenes are copied next to each other: documents may only read
# files inside their own directory.
cp "$root/examples/short-9x16/fonts/Pretendard-Bold.otf" \
   "$root/examples/short-9x16/fonts/Pretendard-Regular.otf" "$assets/"
# The expressive scene's Arabic and emoji fonts and its logo.
cp "$root/crates/text/tests/fonts/NotoSansArabic-subset.ttf" \
   "$root/examples/expressive-9x16/fonts/NotoColorEmoji-subset.ttf" \
   "$root/examples/expressive-9x16/logo.svg" "$assets/"
for s in $SCENES; do
    cp "$here/scenes/$s.ff.json" "$assets/"
done

# The background clip of the video scene: 1920x1080, 30 fps, 6 s, with a
# stereo AAC tone, generated once.
if [ ! -f "$assets/clip.mp4" ]; then
    echo "generating $assets/clip.mp4" >&2
    ffmpeg -nostdin -hide_banner -loglevel error -y \
        -f lavfi -i testsrc2=size=1920x1080:rate=30:duration=6 \
        -f lavfi -i sine=frequency=440:sample_rate=48000:duration=6 \
        -c:v libx264 -preset fast -crf 23 -pix_fmt yuv420p -g 30 \
        -c:a aac -ac 2 -shortest "$assets/clip.mp4.tmp.mp4"
    mv "$assets/clip.mp4.tmp.mp4" "$assets/clip.mp4"
fi

# Tools: "name<TAB>template" lines.
tools=$(printf 'fastframes\t%s render {assets}/{scene}.ff.json -o {out} --force %s' "$ff" "$FF_FLAGS")
for spec in "$@"; do
    name=${spec%%=*}
    tmpl=${spec#*=}
    [ "$name" != "$spec" ] || { echo "expected name=template, got: $spec" >&2; exit 2; }
    tools=$(printf '%s\n%s\t%s' "$tools" "$name" "$tmpl")
done

os=$(uname -s)

# Escapes a string for the replacement side of a sed `s|...|...|` command.
sed_escape() {
    printf '%s' "$1" | sed -e 's/[\\|&]/\\&/g'
}

# Expands a template: expand <template> <scene> <out>
expand() {
    printf '%s' "$1" | sed -e "s|{scene}|$(sed_escape "$2")|g" \
        -e "s|{assets}|$(sed_escape "$assets")|g" -e "s|{out}|$(sed_escape "$3")|g"
}

# Fractional sleep is not POSIX; fall back to whole seconds where it fails.
if sleep 0.02 2>/dev/null; then poll=0.02; else poll=1; fi

# Runs a command once under /usr/bin/time; prints "<seconds> <peak bytes>".
timed() {
    log=$work/time.log
    if [ "$os" = Darwin ]; then
        /usr/bin/time -l sh -c "exec $1" >"$work/stdout.log" 2>"$log" || {
            echo "command failed: $1" >&2; tail -5 "$log" >&2; exit 1; }
        secs=$(awk '/ real /{print $1}' "$log")
        bytes=$(awk '/maximum resident set size/{print $1}' "$log")
    else
        /usr/bin/time -f '%e %M' -o "$log.t" sh -c "exec $1" >"$work/stdout.log" 2>"$log" || {
            echo "command failed: $1" >&2; tail -5 "$log" >&2; exit 1; }
        secs=$(awk 'END{print $1}' "$log.t")
        bytes=$(awk 'END{print $2 * 1024}' "$log.t")
    fi
    echo "$secs $bytes"
}

# Runs a command once, polling the resident memory of its process; prints
# the peak in bytes.
sampled() {
    sh -c "exec $1" >"$work/stdout.log" 2>&1 &
    pid=$!
    peak=0
    while kill -0 "$pid" 2>/dev/null; do
        kb=$(ps -o rss= -p "$pid" 2>/dev/null | tr -d ' ') || kb=
        if [ -n "$kb" ] && [ "$kb" -gt "$peak" ]; then peak=$kb; fi
        sleep "$poll"
    done
    wait "$pid" || { echo "command failed: $1" >&2; exit 1; }
    echo $((peak * 1024))
}

frames_of() {
    case $1 in
        shapes-9x16-5s) echo 150 ;;
        kinetic-16x9-4s) echo 120 ;;
        video-korean-9x16-6s) echo 180 ;;
        expressive-9x16-6s) echo 180 ;;
        *) echo 0 ;;
    esac
}

results=$work/results.txt
: >"$results"
names=$(printf '%s\n' "$tools" | cut -f1)

for scene in $SCENES; do
    # One warm-up run per tool (file cache, first FFmpeg start).
    printf '%s\n' "$tools" | while IFS='	' read -r name tmpl; do
        timed "$(expand "$tmpl" "$scene" "$work/$name-$scene.mp4")" >/dev/null
    done
    i=1
    while [ "$i" -le "$RUNS" ]; do
        printf '%s\n' "$tools" | while IFS='	' read -r name tmpl; do
            r=$(timed "$(expand "$tmpl" "$scene" "$work/$name-$scene.mp4")")
            echo "$scene $name time $r" >>"$results"
            echo "  $scene $name run $i: $r" >&2
        done
        i=$((i + 1))
    done
    if [ "$OWN_RSS" = 1 ]; then
        printf '%s\n' "$tools" | while IFS='	' read -r name tmpl; do
            b=$(sampled "$(expand "$tmpl" "$scene" "$work/$name-$scene.mp4")")
            echo "$scene $name own $b" >>"$results"
        done
    fi
done

median() { sort -n | awk '{v[NR]=$1} END{if (NR%2) print v[(NR+1)/2]; else print (v[NR/2]+v[NR/2+1])/2}'; }
minimum() { sort -n | head -1; }

echo "| scene | tool | wall median (s) | wall min (s) | fps (median) | peak RSS median, process tree (MB) | own RSS, sampled (MB) |"
echo "| --- | --- | ---: | ---: | ---: | ---: | ---: |"
for scene in $SCENES; do
    for name in $names; do
        t=$(awk -v s="$scene" -v n="$name" '$1==s && $2==n && $3=="time"{print $4}' "$results")
        m=$(awk -v s="$scene" -v n="$name" '$1==s && $2==n && $3=="time"{print $5}' "$results")
        o=$(awk -v s="$scene" -v n="$name" '$1==s && $2==n && $3=="own"{print $4}' "$results")
        med=$(printf '%s\n' "$t" | median)
        min=$(printf '%s\n' "$t" | minimum)
        rss=$(printf '%s\n' "$m" | median)
        frames=$(frames_of "$scene")
        own=-
        [ -z "$o" ] || own=$(awk -v b="$o" 'BEGIN{printf "%.0f", b / 1048576}')
        awk -v s="$scene" -v n="$name" -v med="$med" -v min="$min" -v rss="$rss" -v f="$frames" -v own="$own" \
            'BEGIN{printf "| %s | %s | %.2f | %.2f | %.0f | %.0f | %s |\n", s, n, med, min, f / med, rss / 1048576, own}'
    done
done
