#!/bin/sh
# Runs a server for the UI tests: generated media, owner "Owner" with code 123456,
# Paper Boats part-watched, Night Garden's first episode watched and no favorites.
# Usage: apple/test-server.sh [dir] [port]  (defaults: /tmp/dimsum-test 18096). Needs ffmpeg and cargo.
# The server build and the media are shared by every checkout under ~/Library/Caches/dimsum;
# <dir> holds only this run's config and data.
set -eu
dir=${1:-/tmp/dimsum-test}
port=${2:-18096}
root=$(cd "$(dirname "$0")/.." && pwd)
cache=${DIMSUM_CACHE:-$HOME/Library/Caches/dimsum}
# Bump the version whenever the media below changes, so every checkout makes the new set.
media=$cache/media-v2
base=http://localhost:$port

# lock <dir>: waits for a mkdir lock, taking over one whose holder has died.
lock() {
    until mkdir "$1" 2> /dev/null; do
        holder=$(cat "$1/pid" 2> /dev/null || true)
        if [ -n "$holder" ] && ! kill -0 "$holder" 2> /dev/null; then rm -rf "$1"; continue; fi
        sleep 1
    done
    echo $$ > "$1/pid"
}
unlock() { if [ "$(cat "$1/pid" 2> /dev/null)" = $$ ]; then rm -rf "$1"; fi; }

mkdir -p "$cache" "$dir"
lock "$cache/media.lock"
trap 'unlock "$cache/media.lock"' EXIT

video() {
    ffmpeg -v error -f lavfi -i testsrc2=size=640x360:rate=24 -f lavfi -i sine=frequency=440 -t "$1" \
        -c:v libx264 -pix_fmt yuv420p -c:a aac -ac 1 -y "$2"
}

if [ ! -f "$media/.videos" ]; then
    rm -rf "$media/Movies" "$media/Shows"
    mkdir -p "$media/Movies" "$media/Shows/Night Garden"
    video 240 "$media/Movies/Paper Boats (2021).mp4"
    printf '1\n00:00:01,000 --> 00:00:08,000\nHello from the subtitles.\n' > "$media/Movies/Paper Boats (2021).en.srt"
    video 180 "$media/Movies/The Long Tide (2019).mkv"
    video 90 "$media/Shows/Night Garden/Night.Garden.S01E01.Seeds.mp4"
    video 90 "$media/Shows/Night Garden/Night.Garden.S01E02.Roots.mp4"
    video 90 "$media/Shows/Night Garden/Night.Garden.S02E01.Bloom.mp4"
    touch "$media/.videos"
fi

# song <file> <seconds> <title> <artist> <album> <track> [tag=value...]
song() {
    file=$1 secs=$2 title=$3 artist=$4 album=$5 track=$6
    shift 6
    for kv; do set -- "$@" -metadata "$kv"; shift; done
    ffmpeg -v error -f lavfi -i "sine=frequency=$((200 + track * 110))" -t "$secs" -c:a aac -b:a 128k \
        -metadata "title=$title" -metadata "artist=$artist" -metadata "album=$album" -metadata "track=$track" \
        "$@" -movflags use_metadata_tags -y "$file"
}

# cover <file> <from colour> <to colour>
cover() { ffmpeg -v error -f lavfi -i "gradients=s=600x600:c0=$2:c1=$3:nb_colors=2:speed=0" -frames:v 1 -y "$1"; }

# Albums: dated and labelled, one artist with two, a guest feature, a compilation,
# a two-disc album and a 24-bit/96 kHz FLAC with its cover embedded.
if [ ! -f "$media/Music/.v2" ]; then
    rm -rf "$media/Music"
    m=$media/Music
    mkdir -p "$m/Lumen/Quiet Hours" "$m/Lumen/First Light" "$m/Okra Ensemble/Long Weekend" \
        "$m/Compilations/Harbour Sessions" "$m/Mira/Glass Rooms"
    a="Quiet Hours"
    cover "$m/Lumen/$a/cover.jpg" 0x1d3557 0x83c5be
    n=0; for t in "First Hour" "Low Tide" "Lanterns"; do n=$((n + 1))
        song "$m/Lumen/$a/0$n.m4a" 40 "$t" Lumen "$a" $n "album_artist=Lumen" "date=2021-03-12" \
            "genre=Ambient" "publisher=Tidewater Records"
    done
    a="First Light"
    cover "$m/Lumen/$a/cover.jpg" 0xf4a261 0xe76f51
    song "$m/Lumen/$a/01.m4a" 30 "Dawn Chorus" Lumen "$a" 1 "album_artist=Lumen" "date=2018-06-01" "genre=Ambient"
    song "$m/Lumen/$a/02.m4a" 30 "Paper Kites" "Lumen feat. Mira" "$a" 2 "album_artist=Lumen" "date=2018-06-01" "genre=Ambient"
    a="Long Weekend"
    cover "$m/Okra Ensemble/$a/cover.jpg" 0x2a9d8f 0xe9c46a
    for d in 1 2; do for n in 1 2; do
        song "$m/Okra Ensemble/$a/$d-0$n.m4a" 30 "Side $d, Part $n" "Okra Ensemble" "$a" $n "disc=$d/2" \
            "album_artist=Okra Ensemble" "date=2015-09" "genre=Jazz" "publisher=Blue Okra"
    done; done
    a="Harbour Sessions"
    cover "$m/Compilations/$a/cover.jpg" 0x6d597a 0xb56576
    n=0; for who in Lumen "Okra Ensemble" Mira; do n=$((n + 1))
        song "$m/Compilations/$a/0$n.m4a" 30 "Harbour $n" "$who" "$a" $n "compilation=1" "date=2020-11-20" "genre=Various"
    done
    a="Glass Rooms"
    cover "$dir/glass.png" 0xa8dadc 0x457b9d
    for n in 1 2; do
        ffmpeg -v error -f lavfi -i "sine=frequency=$((500 + n * 50)):sample_rate=96000" -i "$dir/glass.png" -t 20 \
            -map 0 -map 1 -c:a flac -sample_fmt s32 -bits_per_raw_sample 24 -c:v png -disposition:v attached_pic \
            -metadata title="Pane $n" -metadata artist=Mira -metadata album_artist=Mira -metadata album="$a" \
            -metadata track=$n -metadata date=2024-02-09 -metadata genre=Electronic -metadata label="Prism Audio" \
            -y "$m/Mira/$a/0$n.flac"
    done
    touch "$m/.v2"
fi
unlock "$cache/media.lock"

mkdir -p "$dir/data"
cat > "$dir/dimsum.json" <<EOF
{
  "listen": "0.0.0.0:$port",
  "data_dir": "$dir/data",
  "name": "Dimsum Test",
  "libraries": [
    { "name": "Movies", "path": "$media/Movies" },
    { "name": "Shows", "path": "$media/Shows" },
    { "name": "Music", "path": "$media/Music" }
  ]
}
EOF

# One build dir for every checkout: cargo only rebuilds what differs. Copy the binary
# out under the lock so another checkout's build can't swap it before it starts.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$cache/target}
lock "$cache/build.lock"
trap 'unlock "$cache/build.lock"' EXIT
cargo build --release -q --manifest-path "$root/server/Cargo.toml"
cp "$CARGO_TARGET_DIR/release/dimsum" "$dir/dimsum"
unlock "$cache/build.lock"
"$dir/dimsum" --config "$dir/dimsum.json" &
server=$!
trap 'kill $server' INT TERM EXIT
until curl -sf "$base/api/server" > /dev/null; do sleep 0.5; done

json() { python3 -c "import sys, json; print(eval(sys.argv[1], {'d': json.load(sys.stdin)}))" "$1"; }
post() { curl -sf -X "$1" "$base$2" -H 'content-type: application/json' ${token:+-H "Authorization: Bearer $token"} ${3:+-d "$3"}; }

if [ "$(post GET /api/server | json "d['setup']")" = True ]; then
    post POST /api/setup '{"name": "Owner", "password": "123456"}' > /dev/null
fi
token=$(post POST /api/login '{"viewer": 1, "secret": "123456"}' | json "d['token']")
post POST /api/scan > /dev/null
id() { post GET "/api/libraries/$1/items" | json "[i['id'] for i in d if i['title'] == '$2'][0]"; }
until post GET /api/libraries/Shows/items | grep -q Seeds; do sleep 0.5; done
post PUT "/api/items/$(id Movies 'Paper Boats')/progress" '{"position": 60}' > /dev/null
post PUT "/api/items/$(id Shows Roots)/progress" '{"watched": false}' > /dev/null
sleep 1  # the latest episode touched decides what Continue Watching offers next
post PUT "/api/items/$(id Shows Seeds)/progress" '{"watched": true}' > /dev/null
# No favorites: the tours add their own and expect them to be the only ones.
post GET /api/favorites | python3 -c '
import sys, json
d = json.load(sys.stdin)
for it in d["movies"] + d["episodes"] + d["tracks"]: print(json.dumps({"type": "item", "id": it["id"]}))
for s in d["shows"]: print(json.dumps({"type": "show", "library": s["library"], "name": s["name"]}))
for a in d["albums"]: print(json.dumps({"type": "album", "library": a["library"], "album_artist": a["album_artist"], "album": a["album"]}))
for a in d["artists"]: print(json.dumps({"type": "artist", "name": a["name"]}))
' | while read -r fav; do post DELETE /api/favorites "$fav" > /dev/null; done

echo "Test server at $base (owner code 123456). Ctrl-C stops it."
wait $server
