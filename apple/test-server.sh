#!/bin/sh
# Runs a server for the UI tests: generated media, owner "Owner" with code 123456,
# Paper Boats part-watched, Night Garden's first episode watched and no favorites.
# Usage: apple/test-server.sh [dir] [port]  (defaults: /tmp/dimsum-test 18096). Needs ffmpeg, swift and cargo.
# The server build and the media are shared by every checkout under ~/Library/Caches/dimsum;
# <dir> holds only this run's config and data.
set -eu
dir=${1:-/tmp/dimsum-test}
port=${2:-18096}
root=$(cd "$(dirname "$0")/.." && pwd)
cache=${DIMSUM_CACHE:-$HOME/Library/Caches/dimsum}
# Bump the version whenever the media below changes, so every checkout makes the new set.
media=$cache/media-v4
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

# video <seconds> <file> <still>: a still from Design/test-art.swift with a slow push-in,
# faded up from black, and a tone. Looks like a film frame when the server grabs one.
video() {
    ffmpeg -v error -loop 1 -framerate 24 -i "$art/$3.png" -f lavfi -i "sine=frequency=330" -t "$1" \
        -vf "scale=1920:-2,zoompan=z='min(1.12,1+on/4000)':d=1:s=1280x720:fps=24,fade=in:0:36,format=yuv420p" \
        -c:v libx264 -preset veryfast -tune stillimage -c:a aac -ac 1 -y "$2"
}

# Films (two with posters), shows (one with a poster) and home videos, like a real library.
art=$cache/art-v1
[ -f "$art/quiet-hours.png" ] || swift "$root/apple/Design/test-art.swift" "$art" > /dev/null
if [ ! -f "$media/.videos" ]; then
    rm -rf "$media/Movies" "$media/Shows" "$media/Family"
    mkdir -p "$media/Movies" "$media/Shows/Night Garden" "$media/Shows/Coastline" "$media/Family"
    video 240 "$media/Movies/Paper Boats (2021).mp4" paper-boats
    printf '1\n00:00:01,000 --> 00:00:08,000\nHello from the subtitles.\n' > "$media/Movies/Paper Boats (2021).en.srt"
    video 180 "$media/Movies/The Long Tide (2019).mkv" long-tide
    # Surround no Apple device decodes (#Dimsum/41): English DTS 5.1, French TrueHD 5.1.
    tide="$media/Movies/The Long Tide (2019).mkv"
    ffmpeg -v error -i "$tide" -map 0:v -map 0:a -map 0:a -c:v copy \
        -filter:a "pan=5.1|c0=c0|c1=c0|c2=c0|c3=c0|c4=c0|c5=c0" -c:a:0 dca -c:a:1 truehd -strict -2 \
        -metadata:s:a:0 language=eng -metadata:s:a:1 language=fra -y "$media/tide.mkv" && mv "$media/tide.mkv" "$tide"
    sips -s format jpeg "$art/long-tide-poster.png" --out "$media/Movies/The Long Tide (2019)-poster.jpg" > /dev/null
    video 120 "$media/Movies/Northbound (2022).mp4" northbound
    sips -s format jpeg "$art/northbound-poster.png" --out "$media/Movies/Northbound (2022)-poster.jpg" > /dev/null
    video 120 "$media/Movies/City of Glass (2017).mp4" city-of-glass
    video 120 "$media/Movies/Lantern Summer (2015).mp4" lantern-summer
    video 90 "$media/Shows/Night Garden/Night.Garden.S01E01.Seeds.mp4" night-garden-1-1
    video 90 "$media/Shows/Night Garden/Night.Garden.S01E02.Roots.mp4" night-garden-1-2
    video 90 "$media/Shows/Night Garden/Night.Garden.S02E01.Bloom.mp4" night-garden-2-1
    sips -s format jpeg "$art/night-garden-poster.png" --out "$media/Shows/Night Garden/poster.jpg" > /dev/null
    n=0; for t in Headland Low.Water Saltmarsh Lighthouse; do n=$((n + 1))
        video 60 "$media/Shows/Coastline/Coastline.S01E0$n.$t.mp4" "coastline-1-$n"
    done
    video 45 "$media/Family/Beach Day (2023).mp4" beach-day
    video 45 "$media/Family/Maya's Birthday (2024).mp4" birthday
    video 45 "$media/Family/First Snow (2022).mp4" first-snow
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

# cover <file> <name>: an album sleeve from Design/test-art.swift.
cover() { sips -Z 600 -s format jpeg "$art/$2.png" --out "$1" > /dev/null; }

# Albums: dated and labelled, one artist with two, a guest feature, a compilation,
# a two-disc album, a 24-bit/96 kHz FLAC, and a multi-row discography for scroll tests.
if [ ! -f "$media/Music/.v4" ]; then
    rm -rf "$media/Music"
    m=$media/Music
    mkdir -p "$m/Lumen/Quiet Hours" "$m/Lumen/First Light" "$m/Okra Ensemble/Long Weekend" \
        "$m/Compilations/Harbour Sessions" "$m/Mira/Glass Rooms"
    a="Quiet Hours"
    cover "$m/Lumen/$a/cover.jpg" quiet-hours
    n=0; for t in "First Hour" "Low Tide" "Lanterns"; do n=$((n + 1))
        song "$m/Lumen/$a/0$n.m4a" 40 "$t" Lumen "$a" $n "album_artist=Lumen" "date=2021-03-12" \
            "genre=Ambient" "publisher=Tidewater Records"
    done
    a="First Light"
    cover "$m/Lumen/$a/cover.jpg" first-light
    song "$m/Lumen/$a/01.m4a" 30 "Dawn Chorus" Lumen "$a" 1 "album_artist=Lumen" "date=2018-06-01" "genre=Ambient"
    song "$m/Lumen/$a/02.m4a" 30 "Paper Kites" "Lumen feat. Mira" "$a" 2 "album_artist=Lumen" "date=2018-06-01" "genre=Ambient"
    a="Long Weekend"
    cover "$m/Okra Ensemble/$a/cover.jpg" long-weekend
    for d in 1 2; do for n in 1 2; do
        song "$m/Okra Ensemble/$a/$d-0$n.m4a" 30 "Side $d, Part $n" "Okra Ensemble" "$a" $n "disc=$d/2" \
            "album_artist=Okra Ensemble" "date=2015-09" "genre=Jazz" "publisher=Blue Okra"
    done; done
    a="Harbour Sessions"
    cover "$m/Compilations/$a/cover.jpg" harbour-sessions
    n=0; for who in Lumen "Okra Ensemble" Mira; do n=$((n + 1))
        song "$m/Compilations/$a/0$n.m4a" 30 "Harbour $n" "$who" "$a" $n "compilation=1" "date=2020-11-20" "genre=Various"
    done
    a="Glass Rooms"
    sips -Z 600 "$art/glass-rooms.png" --out "$dir/glass.png" > /dev/null
    for n in 1 2; do
        ffmpeg -v error -f lavfi -i "sine=frequency=$((500 + n * 50)):sample_rate=96000" -i "$dir/glass.png" -t 20 \
            -map 0 -map 1 -c:a flac -sample_fmt s32 -bits_per_raw_sample 24 -c:v png -disposition:v attached_pic \
            -metadata title="Pane $n" -metadata artist=Mira -metadata album_artist=Mira -metadata album="$a" \
            -metadata track=$n -metadata date=2024-02-09 -metadata genre=Electronic -metadata label="Prism Audio" \
            -y "$m/Mira/$a/0$n.flac"
    done
    # 14 short albums sorted after the fixtures above so Music has 4+ rows on TV and 7+ on iPhone.
    for i in 01 02 03 04 05 06 07 08 09 10 11 12 13 14; do
        a="Vesper $i"
        mkdir -p "$m/Vesper/$a"
        cover "$m/Vesper/$a/cover.jpg" quiet-hours
        song "$m/Vesper/$a/01.m4a" 3 "Track $i" Vesper "$a" 1 "album_artist=Vesper" "date=2020-01-$i" "genre=Ambient"
    done
    touch "$m/.v4"
fi

# IPTV test fixture: reusable HLS stream + crisp transparent channel logos.
iptv_logos=$cache/iptv-logos-v1
[ -f "$iptv_logos/world-news.png" ] || swift "$root/apple/Design/test-iptv-logos.swift" "$iptv_logos" > /dev/null
if [ ! -f "$media/iptv-hls/stream.m3u8" ]; then
    mkdir -p "$media/iptv-hls"
    ffmpeg -v error -i "$media/Movies/Paper Boats (2021).mp4" -t 20 \
        -c copy -f hls -hls_time 4 -hls_list_size 0 \
        -hls_segment_filename "$media/iptv-hls/seg%03d.ts" \
        "$media/iptv-hls/stream.m3u8"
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
    { "name": "Family", "path": "$media/Family" },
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
iptv_server=
trap 'kill $server 2>/dev/null || true; [ -n "$iptv_server" ] && kill $iptv_server 2>/dev/null || true' INT TERM EXIT
until curl -sf "$base/api/server" > /dev/null; do sleep 0.5; done

# Serve a local IPTV fixture (M3U8 playlist, live XMLTV EPG, logos, and playable HLS).
iptv_port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
mkdir -p "$dir/iptv"
ln -sf "$iptv_logos" "$dir/iptv/logos"
ln -sf "$media/iptv-hls" "$dir/iptv/hls"
python3 - "$dir/iptv" "$iptv_port" <<'PY'
import sys, os
from datetime import datetime, timezone, timedelta

out_dir, port = sys.argv[1], sys.argv[2]
base = f"http://127.0.0.1:{port}"
stream = f"{base}/hls/stream.m3u8"

channels = [
    ("world-news", "World News 24", "News", f"{base}/logos/world-news.png",
     "Global Desk Live", "Live breaking headlines, markets, and international reporting from bureaus worldwide.", -22, 38, "Evening Briefing"),
    ("metro-news", "Metro News", "News", f"{base}/logos/metro-news.png",
     "City Tonight", "Local weather, transit updates, and civic stories across the metro area.", -10, 50, "Late Weather"),
    ("cinema-one", "Cinema One", "Movies", f"{base}/logos/cinema-one.png",
     "Paper Boats", "A quiet summer on the coast unfolds through hand-folded paper boats drifting out to sea.", -40, 25, "The Long Tide"),
    ("classic-film", "Classic Film", "Movies", "",
     "Midnight Harbour", "Restored 1962 noir classic filmed on location in monochrome.", -15, 45, "Cinema Archive"),
    ("sports-arena", "Sports Arena", "Sports", f"{base}/logos/sports-arena.png",
     "Championship Live", "Second half coverage from the stadium with live pitchside commentary.", -35, 25, "Post-Match Analysis"),
    ("alpine-outdoor", "Alpine Outdoor", "Sports", f"{base}/logos/alpine-outdoor.png",
     "Ridgeline Descent", "Backcountry skiing and mountaineering across the Dolomites.", -12, 48, "Summit Stories"),
]

world_channels = [
    ("cctv-9", "CCTV-9 Documentary", "Culture;Documentary", "",
     "Wild China", "Exploring landscapes and wildlife across Yunnan and Tibet.", -20, 40, "Silk Road Stories"),
    ("nhk-world", "NHK World", "News;Documentary", f"{base}/logos/world-news.png",
     "Newsline Asia", "Hourly news bulletin covering Asia and the Pacific.", -15, 45, "Direct Talk"),
    ("arte-live", "Arte Live", "Culture;Documentary", "",
     "European Architecture", "Inside landmark contemporary museums across Europe.", -30, 30, "Night Concert"),
    ("travel-asia", "Travel Asia", "Travel", "",
     "Kyoto Morning", "Quiet temples, tea houses, and autumn gardens.", -5, 55, "Harbour Markets"),
]

m3u = ["#EXTM3U"]
for tvg_id, name, group, logo, *_ in channels:
    logo_attr = f' tvg-logo="{logo}"' if logo else ""
    m3u.append(f'#EXTINF:-1 tvg-id="{tvg_id}"{logo_attr} group-title="{group}",{name}')
    m3u.append(stream)
with open(os.path.join(out_dir, "playlist.m3u8"), "w") as f:
    f.write("\n".join(m3u) + "\n")

m3u2 = ["#EXTM3U"]
for tvg_id, name, group, logo, *_ in world_channels:
    logo_attr = f' tvg-logo="{logo}"' if logo else ""
    m3u2.append(f'#EXTINF:-1 tvg-id="{tvg_id}"{logo_attr} group-title="{group}",{name}')
    m3u2.append(stream)
with open(os.path.join(out_dir, "world.m3u8"), "w") as f:
    f.write("\n".join(m3u2) + "\n")

now = datetime.now(timezone.utc)
def fmt(dt): return dt.strftime("%Y%m%d%H%M%S +0000")

all_channels = channels + world_channels
xml = ['<?xml version="1.0" encoding="UTF-8"?>', "<tv>"]
for tvg_id, name, *_ in all_channels:
    xml.append(f'  <channel id="{tvg_id}"><display-name>{name}</display-name></channel>')
for tvg_id, _name, _group, _logo, now_title, now_desc, s_min, e_min, next_title in all_channels:
    t0 = now + timedelta(minutes=s_min)
    t1 = now + timedelta(minutes=e_min)
    t2 = t1 + timedelta(minutes=60)
    xml.append(f'  <programme start="{fmt(t0)}" stop="{fmt(t1)}" channel="{tvg_id}">')
    xml.append(f'    <title>{now_title}</title>')
    xml.append(f'    <desc>{now_desc}</desc>')
    xml.append('  </programme>')
    xml.append(f'  <programme start="{fmt(t1)}" stop="{fmt(t2)}" channel="{tvg_id}">')
    xml.append(f'    <title>{next_title}</title>')
    xml.append('  </programme>')
xml.append("</tv>")
with open(os.path.join(out_dir, "epg.xml"), "w") as f:
    f.write("\n".join(xml) + "\n")
PY
python3 -m http.server "$iptv_port" --bind 127.0.0.1 --directory "$dir/iptv" > /dev/null 2>&1 &
iptv_server=$!
until curl -sf "http://127.0.0.1:$iptv_port/playlist.m3u8" > /dev/null; do sleep 0.2; done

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

# Seed realistic IPTV sources if none exist yet, and clear any IPTV channel favorites.
if [ "$(post GET /api/iptv/sources | json 'len(d)')" = 0 ]; then
    post POST /api/iptv/sources "{\"name\": \"Home TV\", \"url\": \"http://127.0.0.1:$iptv_port/playlist.m3u8\", \"epg_url\": \"http://127.0.0.1:$iptv_port/epg.xml\"}" > /dev/null
    post POST /api/iptv/sources "{\"name\": \"World Channels\", \"url\": \"http://127.0.0.1:$iptv_port/world.m3u8\", \"epg_url\": \"http://127.0.0.1:$iptv_port/epg.xml\"}" > /dev/null
    until post GET /api/iptv/channels | grep -q "World News 24" && post GET /api/iptv/channels | grep -q "CCTV-9 Documentary"; do sleep 0.5; done
fi
post GET /api/iptv/channels | python3 -c '
import sys, json
for ch in json.load(sys.stdin):
    if ch.get("favorite"): print(ch["id"])
' | while read -r cid; do post DELETE "/api/iptv/channels/$cid/favorite" > /dev/null; done

echo "Test server at $base (owner code 123456). Ctrl-C stops it."
wait $server
