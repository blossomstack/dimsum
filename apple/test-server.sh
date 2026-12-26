#!/bin/sh
# Runs a server for the UI tests: generated media, owner "Owner" with code 123456,
# Paper Boats part-watched and Night Garden's first episode watched.
# Usage: apple/test-server.sh [dir] [port]  (defaults: /tmp/dimsum-test 18096). Needs ffmpeg and cargo.
set -eu
dir=${1:-/tmp/dimsum-test}
port=${2:-18096}
root=$(cd "$(dirname "$0")/.." && pwd)
media=$dir/media
base=http://localhost:$port

video() {
    ffmpeg -v error -f lavfi -i testsrc2=size=640x360:rate=24 -f lavfi -i sine=frequency=440 -t "$1" \
        -c:v libx264 -pix_fmt yuv420p -c:a aac -ac 1 -y "$2"
}

if [ ! -d "$media" ]; then
    mkdir -p "$media/Movies" "$media/Shows/Night Garden" "$media/Music/Lumen/Quiet Hours"
    video 240 "$media/Movies/Paper Boats (2021).mp4"
    printf '1\n00:00:01,000 --> 00:00:08,000\nHello from the subtitles.\n' > "$media/Movies/Paper Boats (2021).en.srt"
    video 180 "$media/Movies/The Long Tide (2019).mkv"
    video 90 "$media/Shows/Night Garden/Night.Garden.S01E01.Seeds.mp4"
    video 90 "$media/Shows/Night Garden/Night.Garden.S01E02.Roots.mp4"
    video 90 "$media/Shows/Night Garden/Night.Garden.S02E01.Bloom.mp4"
    for n in 1 2 3; do
        ffmpeg -v error -f lavfi -i "sine=frequency=$((300 + n * 100))" -t 40 -c:a aac \
            -metadata title="Track $n" -metadata artist=Lumen -metadata album="Quiet Hours" -metadata track=$n \
            -y "$media/Music/Lumen/Quiet Hours/0$n.m4a"
    done
fi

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

cargo build --release -q --manifest-path "$root/server/Cargo.toml"
"$root/server/target/release/dimsum" --config "$dir/dimsum.json" &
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

echo "Test server at $base (owner code 123456). Ctrl-C stops it."
wait $server
