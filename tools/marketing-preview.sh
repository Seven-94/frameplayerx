#!/bin/bash
# Renders the website's pictures and its cinema video with the desktop
# preview, from films and panoramas that may be shown freely:
#
#   Big Buck Bunny, in 3D (c) Blender Foundation, www.bigbuckbunny.org, CC BY 3.0
#   Sintel (c) Blender Foundation, www.sintel.org, CC BY 3.0
#   Tears of Steel (c) Blender Foundation, mango.blender.org, CC BY 3.0
#   Cosmos Laundromat (c) Blender Foundation, gooseberry.blender.org, CC BY 4.0
#   Spring (c) Blender Studio, studio.blender.org, CC BY 4.0
#   Simon's Town Rocks, Cape Hill, Lakeside and Kiara Dawn, Poly Haven, CC0
#
# A page that shows the Blender films has to credit them.
#
# Usage: tools/marketing-preview.sh OUT_DIR
# MARKETING_VIDEO=0 leaves out the video. FFMPEG names the ffmpeg to use.
# The sources are kept in ~/.cache/frameplayerx-marketing.
set -euo pipefail
cd "$(dirname "$0")/.."
out="$(mkdir -p "${1:?usage: $0 OUT_DIR}" && cd "$1" && pwd)"

find_ffmpeg() {
  if [ -n "${FFMPEG:-}" ]; then
    printf '%s\n' "$FFMPEG"
    return
  fi
  if command -v ffmpeg; then
    return
  fi
  for candidate in /mnt/c/Users/*/AppData/Local/UniGetUI/Chocolatey/bin/ffmpeg.exe; do
    if [ -x "$candidate" ]; then
      printf '%s\n' "$candidate"
      return
    fi
  done
  echo "ffmpeg not found; install it or set FFMPEG=/path/to/ffmpeg" >&2
  exit 1
}
FFMPEG="$(find_ffmpeg)"
export FFMPEG

# A path as that ffmpeg takes it: under WSL it may be Windows'.
ff_path() {
  case "$FFMPEG" in
    *.exe) wslpath -w "$1" ;;
    *) printf '%s' "$1" ;;
  esac
}

cache="${XDG_CACHE_HOME:-$HOME/.cache}/frameplayerx-marketing"
raw="$cache/raw"
clips="$cache/clips-2"
mkdir -p "$raw" "$clips"

fetch() {
  local dst="$raw/$1" url="$2"
  if [ ! -s "$dst" ]; then
    echo "Downloading $1..."
    curl -fL --retry 3 -o "$dst.part" "$url"
    mv "$dst.part" "$dst"
  fi
}

# have CLIP...: whether these clips are made, so that their source isn't needed.
have() {
  local clip
  for clip in "$@"; do
    [ -s "$clips/$clip" ] || return 1
  done
}

# encode NAME ARGS...: a clip without sound, made once.
encode() {
  local dst="$clips/$1"
  shift
  if [ ! -s "$dst" ]; then
    echo "Encoding $(basename "$dst")..."
    "$FFMPEG" -y -loglevel error "$@" -an -c:v libx265 -pix_fmt yuv420p10le -preset fast -crf 16 "$(ff_path "$dst")"
  fi
}

# panorama NAME HDRI: 10 seconds of a still 8K 360° picture.
panorama() {
  if ! have "$1"; then
    fetch "$2.jpg" "https://dl.polyhaven.org/file/ph-assets/HDRIs/extra/Tonemapped%20JPG/$2.jpg"
    echo "Encoding $1..."
    "$FFMPEG" -y -loglevel error -loop 1 -framerate 10 -i "$(ff_path "$raw/$2.jpg")" -t 10 \
      -c:v libx265 -pix_fmt yuv420p -preset ultrafast -crf 14 "$(ff_path "$clips/$1")"
  fi
}

wikimedia=https://upload.wikimedia.org/wikipedia/commons
bunny=http://distribution.bbb3d.renderfarming.net/video/mp4/bbb_sunflower_1080p_30fps_stereo_abl.mp4
have Sintel.mp4 sintel-bars.mp4 ||
  fetch sintel_trailer.ogv "$wikimedia/0/06/Sintel_trailer-1080p.ogv"
have Spring.mp4 spring-forest.mp4 spring-mountains.mp4 ||
  fetch spring.webm "$wikimedia/a/a5/Spring_-_Blender_Open_Movie.webm"
have "Tears of Steel.mp4" ||
  fetch tos.webm "$wikimedia/c/cb/Tears_of_Steel_1080p.webm"
have "Cosmos Laundromat.mp4" ||
  fetch cosmos.webm "$wikimedia/3/36/Cosmos_Laundromat_-_First_Cycle_-_Official_Blender_Foundation_release.webm"

encode "Big Buck Bunny_TB.mp4" -ss 88 -i "$bunny" -t 10
encode Spring.mp4 -ss 326 -i "$(ff_path "$raw/spring.webm")" -t 14
encode spring-forest.mp4 -ss 196 -i "$(ff_path "$raw/spring.webm")" -t 10
# Cropped to 1.43:1, the shape of the Grand's screen.
encode spring-mountains.mp4 -ss 385.5 -i "$(ff_path "$raw/spring.webm")" -t 8.9 -vf crop=1228:858:380:0
# The trailer's film without its black bars, and with them.
encode Sintel.mp4 -ss 27 -i "$(ff_path "$raw/sintel_trailer.ogv")" -t 14 -vf crop=1920:816:0:132
encode sintel-bars.mp4 -ss 27 -i "$(ff_path "$raw/sintel_trailer.ogv")" -t 14
encode "Tears of Steel.mp4" -ss 262 -i "$(ff_path "$raw/tos.webm")" -t 14
encode "Cosmos Laundromat.mp4" -ss 78 -i "$(ff_path "$raw/cosmos.webm")" -t 14
panorama "Simon's Town Rocks_360.mp4" simons_town_rocks
panorama "Cape Hill_360.mp4" cape_hill
panorama "Lakeside_360.mp4" lakeside
panorama "Kiara Dawn_360.mp4" kiara_1_dawn

home="$(mktemp -d)"
# Short, as the library page shows it; only ever made and removed here.
videos=/tmp/frameplayerx-videos
mkdir "$videos"
jf_pid=
cleanup() {
  if [ -n "$jf_pid" ]; then kill "$jf_pid" 2>/dev/null || true; fi
  rm -rf "$home" "$videos"
}
trap cleanup EXIT
if [ -d "$HOME/.local/share/fonts" ]; then
  mkdir -p "$home/.local/share"
  ln -s "$HOME/.local/share/fonts" "$home/.local/share/fonts"
fi
movies="$videos/Movies"
mkdir "$movies"
for f in "Big Buck Bunny_TB.mp4" Spring.mp4 Sintel.mp4 "Tears of Steel.mp4" \
  "Cosmos Laundromat.mp4" "Simon's Town Rocks_360.mp4" "Cape Hill_360.mp4" \
  "Lakeside_360.mp4" "Kiara Dawn_360.mp4"; do
  cp "$clips/$f" "$movies/$f"
done

jf_port_file="$home/jf.port"
python3 - "$home" "$jf_port_file" <<'PY' &
import glob, http.server, json, os, sqlite3, sys, urllib.parse

home, port_file = sys.argv[1], sys.argv[2]

def library_db():
    base = os.path.join(home, ".local/share/frameplayerx")
    named = sorted(
        glob.glob(os.path.join(base, "library-*.sqlite3")),
        key=lambda p: int(os.path.basename(p)[len("library-"):-len(".sqlite3")]),
    )
    return named[-1] if named else os.path.join(base, "library.sqlite3")

def thumb_for(title_prefix):
    # The library says where each video's thumbnail is: with the shared
    # ones every profile uses, or where it was left off.
    db_path = library_db()
    thumb_dir = os.path.join(home, ".cache/frameplayerx/shared-thumbnails")
    if os.path.exists(db_path):
        with sqlite3.connect(db_path) as db:
            row = db.execute(
                "SELECT thumbnail, resume_thumbnail FROM media WHERE title LIKE ? LIMIT 1",
                (title_prefix + "%",),
            ).fetchone()
            for p in row or ():
                if p and os.path.exists(p):
                    return p
    jpgs = sorted(glob.glob(os.path.join(thumb_dir, "*.jpg")))
    return jpgs[0] if jpgs else None

MINUTE = 600_000_000  # in the server's 100 ns ticks

def video(id, name, year, minutes, file, at=0, **marks):
    return {"Id": id, "Name": name, "Type": "Video", "ProductionYear": year,
            "RunTimeTicks": int(minutes * MINUTE), "Path": "/media/" + file,
            "UserData": {"PlaybackPositionTicks": int(at * MINUTE), **marks}}

BUNNY = video("v_bunny", "Big Buck Bunny", 2008, 10.6, "Big Buck Bunny_TB.mp4", 3.6, IsFavorite=True)
SPRING = video("v_spring", "Spring", 2019, 7.7, "Spring.mp4", 5.5)
SINTEL = video("v_sintel", "Sintel", 2010, 14.8, "Sintel.mp4", IsFavorite=True)
TEARS = video("v_tears", "Tears of Steel", 2012, 12.2, "Tears of Steel.mp4")
COSMOS = video("v_cosmos", "Cosmos Laundromat", 2015, 12.2, "Cosmos Laundromat.mp4", Played=True)
ROCKS = video("v_rocks", "Simon's Town Rocks", 2025, 8.0, "Simon's Town Rocks_360.mp4", 2.0)
CAPE = video("v_cape", "Cape Hill", 2025, 8.7, "Cape Hill_360.mp4")
LAKE = video("v_lake", "Lakeside", 2024, 6.4, "Lakeside_360.mp4")
DAWN = video("v_dawn", "Kiara Dawn", 2024, 9.2, "Kiara Dawn_360.mp4", IsFavorite=True)

THUMBS = {v["Id"]: v["Name"] for v in (BUNNY, SPRING, SINTEL, TEARS, COSMOS, ROCKS, CAPE, LAKE, DAWN)}
THUMBS.update(lib_films="Spring", lib_vr="Simon's Town Rocks", lib_3d="Big Buck Bunny")

VIEWS = {"Items": [
    {"Id": "lib_films", "Name": "Films", "Type": "CollectionFolder", "CollectionType": "movies", "ChildCount": 142},
    {"Id": "lib_3d", "Name": "3D films", "Type": "CollectionFolder", "CollectionType": "movies", "ChildCount": 23},
    {"Id": "lib_vr", "Name": "VR videos", "Type": "CollectionFolder", "CollectionType": "homevideos", "ChildCount": 58},
]}
RESUME = {"Items": [SPRING, BUNNY, ROCKS]}
LATEST = {"lib_films": [SINTEL, TEARS, SPRING, COSMOS, BUNNY], "lib_3d": [BUNNY], "lib_vr": [CAPE, LAKE, DAWN, ROCKS]}

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def do_GET(self):
        path = self.path.split("?", 1)[0]
        query = self.path.split("?", 1)[1] if "?" in self.path else ""
        q = urllib.parse.parse_qs(query)
        if path.startswith("/Items/") and "/Images/" in path:
            item_id = path.split("/")[2]
            jpg = thumb_for(THUMBS.get(item_id, "Spring"))
            if jpg and os.path.exists(jpg):
                with open(jpg, "rb") as f:
                    data = f.read()
                self.send_response(200)
                self.send_header("Content-Type", "image/jpeg")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                return
        if path.endswith("/Views"):
            body = VIEWS
        elif path.endswith("/Items/Resume"):
            body = RESUME
        elif path.endswith("/Items/Latest"):
            pid = q.get("ParentId", [""])[0]
            body = LATEST.get(pid, [])
        elif path == "/Users/u1/Items":
            pid = q.get("ParentId", ["lib_films"])[0]
            items = LATEST.get(pid, LATEST["lib_films"])
            body = {"Items": items, "TotalRecordCount": len(items)}
        else:
            body = {"Items": [], "TotalRecordCount": 0}
        raw = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()

srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
with open(port_file, "w") as f:
    f.write(str(srv.server_port))
srv.serve_forever()
PY
jf_pid=$!
while [ ! -s "$jf_port_file" ]; do sleep 0.05; done
jf_port="$(cat "$jf_port_file")"

mkdir -p "$home/.config/frameplayerx"
(umask 077 && cat >"$home/.config/frameplayerx/sources.json" <<EOF
[{"type": "library", "id": "movies", "name": "Movies", "folder": "$movies"},
 {"type": "mediabrowser", "id": "jellyfin", "name": "Jellyfin", "url": "http://127.0.0.1:$jf_port", "access_token": "tok", "user_id": "u1"}]
EOF
)

cargo build -p frameplayerx
# As the headset shows it, not the PC version.
export FRAMEPLAYERX_HEADSET=1
app="${CARGO_TARGET_DIR:-target}/debug/frameplayerx"

# preview SIZE: runs the script on standard input.
preview() {
  cat >"$home/script.fps"
  HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
    XDG_CACHE_HOME="$home/.cache" \
    "$app" --preview "$out" --script "$home/script.fps" --size "$1"
}

# The library's videos and their thumbnails: decoding 8K takes a while here.
thumbnails_made() {
  python3 - "$home" <<'PY'
import glob, os, sqlite3, sys
named = glob.glob(sys.argv[1] + "/.local/share/frameplayerx/library-*.sqlite3")
if not named:
    sys.exit(1)
with sqlite3.connect(named[0]) as db:
    made = [t for (t,) in db.execute("SELECT thumbnail FROM media") if t and os.path.exists(t)]
sys.exit(len(made) < 9)
PY
}
tries=0
until thumbnails_made; do
  tries=$((tries + 1))
  if [ "$tries" -gt 12 ]; then
    echo "The library's thumbnails weren't made" >&2
    exit 1
  fi
  preview 512 <<<"wait 15"
done

# A picture of each film at its best moment, in place of the thumbnail made
# of a clip a few seconds long.
still() {
  "$FFMPEG" -y -loglevel error -ss "$2" -i "$(ff_path "$clips/$1")" -frames:v 1 \
    -vf "${4:+$4,}scale=640:360:force_original_aspect_ratio=increase,crop=640:360" \
    "$(ff_path "$cache/$3.jpg")"
}
still "Big Buck Bunny_TB.mp4" 4 still-bunny "crop=iw:ih/2:0:0"
still Spring.mp4 2 still-spring
still Sintel.mp4 2 still-sintel
still "Tears of Steel.mp4" 8 still-tears
still "Cosmos Laundromat.mp4" 7 still-cosmos

# What has been watched, and the films' real lengths. Not their sizes: a file
# of another size is scanned again.
python3 - "$home" "$cache" <<'PY'
import glob, os, shutil, sqlite3, sys, time

home, cache = sys.argv[1], sys.argv[2]
base = os.path.join(home, ".local/share/frameplayerx")
db_path = sorted(
    glob.glob(os.path.join(base, "library-*.sqlite3")),
    key=lambda p: int(os.path.basename(p)[len("library-"):-len(".sqlite3")]),
)[-1]
now = int(time.time())
# Title, its still, seconds, left off at, favorite, rating, last played, story.
VIDEOS = [
    ("Big Buck Bunny", "bunny", 634, 214, 1, 5, now - 5400,
     "A giant rabbit with a big heart takes on three small bullies. Blender Foundation, CC BY 3.0."),
    ("Spring", "spring", 464, 330, 1, 5, now - 900,
     "A shepherd girl and her dog face ancient spirits to bring spring to their valley. Blender Studio, CC BY 4.0."),
    ("Sintel", "sintel", 888, 0, 1, 4, now - 86400,
     "A lone warrior searches for the baby dragon she befriended. Blender Foundation, CC BY 3.0."),
    ("Tears of Steel", "tears", 734, 0, 0, 0, None,
     "Scientists and warriors gather in Amsterdam to undo a moment of the past. Blender Foundation, CC BY 3.0."),
    ("Cosmos Laundromat", "cosmos", 730, 0, 0, 4, None,
     "A sheep on a desolate island meets a salesman who offers him any life he wants. Blender Foundation, CC BY 4.0."),
    ("Simon's Town Rocks", None, 480, 121, 0, 0, now - 14000, "Poly Haven, CC0."),
    ("Cape Hill", None, 525, 0, 0, 0, None, "Poly Haven, CC0."),
    ("Lakeside", None, 384, 0, 0, 0, None, "Poly Haven, CC0."),
    ("Kiara Dawn", None, 552, 0, 1, 0, None, "Poly Haven, CC0."),
]
with sqlite3.connect(db_path) as db:
    db.execute("DELETE FROM history")
    for title, still, length, at, favorite, rating, played, story in VIDEOS:
        id, thumbnail = db.execute(
            "SELECT id, thumbnail FROM media WHERE title LIKE ?", (title + "%",)
        ).fetchone()
        if still:
            shutil.copyfile(f"{cache}/still-{still}.jpg", thumbnail)
        left_off = None
        if at:
            left_off = thumbnail.replace(".jpg", "-left-off.jpg")
            shutil.copyfile(thumbnail, left_off)
        db.execute(
            """UPDATE media SET duration = ?, resume_position = ?, favorite = ?,
                   rating = ?, play_count = ?, last_played = ?, description = ?,
                   resume_thumbnail = ?, resume_thumbnail_at = ? WHERE id = ?""",
            (length, at, favorite, rating, int(bool(played and not at)), played,
             story, left_off, at or None, id),
        )
        if played:
            db.execute(
                """INSERT INTO history (media_id, started_at, updated_at, position, completed)
                   VALUES (?, ?, ?, ?, ?)""",
                (id, played - 300, played, at, int(not at)),
            )
PY

# The pages, flat and pixel for pixel.
preview 1024 <<EOF
battery 88
pointer-hide
wait 1.5
screen home
frames 10
panel main ui-home
open-source movies
wait 1.5
panel main ui-library
open-source jellyfin
wait 2
panel main ui-jellyfin
screen settings controller
frames 6
panel main ui-controller
EOF

# The clips play from their start from here on.
python3 - "$home" <<'PY'
import glob, sqlite3, sys
for path in glob.glob(sys.argv[1] + "/.local/share/frameplayerx/library-*.sqlite3"):
    with sqlite3.connect(path) as db:
        db.execute("UPDATE media SET resume_position = 0")
PY

scenes="$home/scenes.fps"
cat >"$scenes" <<EOF
battery 88
foveation off
wait 1
# The player in an 8K 360° video, and its panels close up.
open $movies/Simon's Town Rocks_360.mp4
wait-playing 60
seek 2
wait 1
pause
camera 1650 1045 94 0 2
look -36 -7
recenter
frames 10
look -36 -13
point bar 0.50 0.66
frames 8
shot scene-vr
panel bar close-controls
adjust 4
frames 8
panel adjust close-picture
button secondary
# Recentring turned everything; the rest faces ahead again.
look 0 0
recenter
frames 4

# The cinemas with their lights up, so the rooms show. Sintel's first second
# has damaged blocks in this copy.
pointer-hide
environment classic
open $movies/Cosmos Laundromat.mp4
wait-playing 60
wait-cinema
seek 7
wait 0.8
pause
hide-controls
view cinema_row 9
look 20 -9
lights 0.7
camera 1650 1045 80 0 2
frames 10
shot scene-classic
environment luxe
open $movies/Sintel.mp4
wait-playing 60
wait-cinema
seek 11
wait 0.8
pause
hide-controls
view cinema_row 8
look 11 -13
lights 0.9
camera 1650 1045 74 0 2
frames 10
shot scene-luxe
view cinema_row 1
look 158 6
lights 1
camera 1650 1045 84 0 2
frames 10
shot scene-luxe-seats
environment grand
open $videos/spring-mountains.mp4
wait-playing 60
pause
wait-cinema
seek 4.5
wait 1.2
hide-controls
view grand_row 11
look 16 0
lights 1
camera 1650 1045 104 0 2
frames 10
shot scene-grand
# The Den and the Park take a while to load in a debug build.
environment den
open $movies/Tears of Steel.mp4
wait-playing 60
wait 12
wait 12
wait-cinema
seek 11
wait 1
pause
hide-controls
look 26 -5
lights 1
camera 1650 1045 103 0 2
frames 10
shot scene-den
environment park
open $movies/Big Buck Bunny_TB.mp4
wait-playing 60
wait 12
wait 12
wait-cinema
seek 5.2
wait 1
pause
hide-controls
view seat_distance 30
look 14 1
lights 1
camera 1650 1045 107 0 2
frames 10
shot scene-park

# A film in front of the aurora.
environment aurora
open $videos/spring-forest.mp4
wait-playing 60
seek 5
wait 0.8
pause
hide-controls
look 0 0
view screen_distance 4.2
view screen_curvature 0.3
lights 0.8
camera 1650 1045 88 0.04 2
frames 10
shot scene-aurora

# A 3D film as it shows; its file is file-3d.png.
open $movies/Big Buck Bunny_TB.mp4
wait-playing 60
seek 4.5
wait 0.8
pause
hide-controls
view screen_distance 3.8
lights 0.5
frames 10
shot scene-3d
EOF
if [ "${MARKETING_VIDEO:-1}" != 0 ]; then
  cat >>"$scenes" <<EOF

# The Luxe's lights going down as the film starts, from the side to the screen.
environment luxe
open $movies/Sintel.mp4
wait-playing 60
pause
wait-cinema
seek 8.8
wait 0.6
hide-controls
view cinema_row 8
camera 1280 800 76 0 2
look 26 -13
lights 0.9
frames 4
record-start video-cinema.mp4 30
resume
frames 12
sweep 26 -13 0 -7 105 0.9 0.06
frames 9
record-stop
EOF
fi
cp "$clips/spring-forest.mp4" "$clips/spring-mountains.mp4" "$clips/sintel-bars.mp4" "$videos/"
preview 1024 <"$scenes"

# The same moment of a film with black bars, before and after Crop black bars.
for crop in false true; do
  printf '{"crop_bars": %s}\n' "$crop" >"$home/.config/frameplayerx/settings.json"
  preview 1024 <<EOF
pointer-hide
environment aurora
open $videos/sintel-bars.mp4
wait-playing 60
wait 3
seek 1.5
wait 1
pause
hide-controls
view screen_distance 3.6
lights 0.6
camera 1650 1045 92 0 2
frames 10
shot scene-bars-crop-$crop
EOF
done
"$FFMPEG" -y -loglevel error -ss 4.5 -i "$(ff_path "$clips/Big Buck Bunny_TB.mp4")" -frames:v 1 "$(ff_path "$out/file-3d.png")"

ls -lh "$out"
