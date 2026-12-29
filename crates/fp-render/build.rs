//! Compiles the WGSL shaders to SPIR-V with naga (pure Rust, no external
//! tools), and embeds the cinema rooms.

use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Each SPIR-V module and the WGSL files joined into it: WGSL has no
/// includes, so shared code is put in front.
const MODULES: [(&str, &[&str]); 11] = [
    ("scene", &["stars", "hdr", "scene", "planes"]),
    ("scene_tp10", &["stars", "hdr", "scene", "planes_tp10"]),
    ("quad", &["quad"]),
    ("cinema", &["stars", "cinema"]),
    ("egui", &["egui"]),
    ("q10c", &["q10c", "dovi"]),
    ("dovi_planes", &["dovi_planes", "dovi"]),
    ("peak", &["hdr", "peak", "peak_planes"]),
    ("peak_tp10", &["hdr", "peak", "peak_tp10"]),
    ("focus", &["focus"]),
    ("sky", &["sky"]),
];

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    // The PC version's decoders make pictures larger than what they show.
    let pc = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch == "x86_64");
    prepare_cinema(&out);
    for (name, files) in MODULES {
        let mut src = String::new();
        for &file in files {
            let file = if pc && file == "planes" {
                "planes_part"
            } else {
                file
            };
            let path = format!("shaders/{file}.wgsl");
            println!("cargo:rerun-if-changed={path}");
            src += &std::fs::read_to_string(&path).expect("shader source");
            src.push('\n');
        }
        let module = match naga::front::wgsl::parse_str(&src) {
            Ok(m) => m,
            Err(e) => panic!("{name} ({files:?}):\n{}", e.emit_to_string(&src)),
        };
        let info = match naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        {
            Ok(i) => i,
            Err(e) => panic!("{name}: validation failed:\n{}", e.emit_to_string(&src)),
        };
        let options = naga::back::spv::Options {
            lang_version: (1, 3),
            flags: naga::back::spv::WriterFlags::empty(),
            ..Default::default()
        };
        let words = naga::back::spv::write_vec(&module, &info, &options, None)
            .unwrap_or_else(|e| panic!("{name}: SPIR-V generation failed: {e}"));
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        std::fs::write(out.join(format!("{name}.spv")), bytes).expect("write spv");
    }
}

/// A room's `params.json`: its screen and seats in metres, the origin
/// being one seat's eyes, looking along -Z.
#[derive(Deserialize)]
struct RoomParams {
    screen_width: f32,
    screen_height: f32,
    screen_center: [f32; 3],
    /// The most the screen may curve, 1 over its radius in metres.
    max_curvature: f32,
    /// Eye positions on or near the screen's centre line, one per row.
    seats: Vec<[f32; 3]>,
    /// The sizes the screen comes in, smallest first, each with its panel's
    /// mesh; the screen above is one of them.
    #[serde(default)]
    screens: Vec<ScreenParams>,
    /// Where you may sit in a room without rows; its one seat is where you
    /// start.
    distances: Option<Distances>,
    /// The meshes that go with you from there: what you sit on.
    #[serde(default)]
    yours: Vec<u32>,
    /// The mesh that is the open sky over it, if it has one.
    sky: Option<u32>,
    /// How much of its light stays with the house lights down.
    #[serde(default = "cinema_dimmed")]
    dimmed: f32,
    /// How much brighter than a real screen's its light on the room is, for
    /// a room with film.bin.
    #[serde(default = "film_gain")]
    film_gain: f32,
    /// How near the eyes it is cut off, metres. The farther that is,
    /// the finer things far away are told apart in depth.
    #[serde(default = "cinema_near")]
    near: f32,
    /// Where its walls are, if it has any.
    #[serde(flatten)]
    walls: Option<WallParams>,
}

/// The side walls' distance from the centre line, the back wall's z and the
/// ceiling's height.
#[derive(Deserialize)]
struct WallParams {
    side_wall_x: f32,
    back_wall_z: f32,
    ceiling_y: f32,
}

/// How near the screen and how far from it, metres.
#[derive(Deserialize)]
struct Distances {
    nearest: f32,
    farthest: f32,
}

/// What stays of a cinema's light with the house lights down.
fn cinema_dimmed() -> f32 {
    0.042
}

fn cinema_near() -> f32 {
    0.05
}

fn film_gain() -> f32 {
    1.0
}

#[derive(Deserialize)]
struct ScreenParams {
    width: f32,
    height: f32,
    center: [f32; 3],
    mesh: u32,
}

fn prepare_cinema(out: &Path) {
    let rooms = ["classic", "luxe", "grand", "den", "park"].map(cinema_asset);
    std::fs::write(
        out.join("cinema_assets.rs"),
        format!(
            "const ASSETS: [Option<CinemaAsset>; {}] = [{}];\n",
            rooms.len(),
            rooms.join(", ")
        ),
    )
    .expect("write cinema asset table");
}

/// The room in `rooms/<name>`, if it is there (`tools/cinema/make_cinema.py`
/// writes it): its mesh file, and its textures in the order the mesh file
/// counts them: `cinema-hall.jpg`, then `props.jpg`, `near.jpg`, `sky.png`
/// and `detail.png` where the room has them. `<name>-own.jpg` is how bright the
/// surfaces on `<name>.jpg` are themselves, for film light.
fn cinema_asset(name: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("rooms")
        .join(name);
    println!("cargo:rerun-if-changed={}", dir.display());
    let metadata = dir.join("params.json");
    if !metadata.exists() {
        return "None".to_string();
    }
    let json = std::fs::read_to_string(&metadata)
        .unwrap_or_else(|e| panic!("reading {}: {e}", metadata.display()));
    let room: RoomParams =
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("{name} params.json: {e}"));
    let finite = |v: &[f32; 3]| v.iter().all(|c| c.is_finite());
    assert!(
        room.screen_width > 0.0
            && room.screen_height > 0.0
            && finite(&room.screen_center)
            && room.max_curvature.is_finite()
            && room.max_curvature >= 0.0
            && !room.seats.is_empty()
            && room
                .seats
                .iter()
                .all(|seat| finite(seat) && seat[2] > room.screen_center[2]),
        "{name} params.json: needs a screen and at least one seat in front of it"
    );
    assert!(
        room.screens
            .iter()
            .all(|s| s.width > 0.0 && s.height > 0.0 && finite(&s.center)),
        "{name} params.json: a screen size needs a size and a centre"
    );
    assert!(
        (0.0..=1.0).contains(&room.dimmed),
        "{name} params.json: dimmed is a share of the light, 0 to 1"
    );
    assert!(
        (0.01..=0.5).contains(&room.near),
        "{name} params.json: near is where the eyes stop seeing it, 0.01 to 0.5 m"
    );
    assert!(
        (0.0..=8.0).contains(&room.film_gain),
        "{name} params.json: film_gain is a factor, up to 8"
    );
    let start = room.seats[0][2] - room.screen_center[2];
    assert!(
        room.distances
            .as_ref()
            .is_none_or(|d| 0.0 < d.nearest && (d.nearest..=d.farthest).contains(&start)),
        "{name} params.json: its seat is one of the distances you may sit at"
    );
    assert!(
        room.walls.as_ref().is_none_or(|w| {
            w.side_wall_x > room.screen_width / 2.0
                && room.seats.iter().all(|seat| {
                    seat[0].abs() < w.side_wall_x
                        && seat[2] < w.back_wall_z
                        && seat[1] < w.ceiling_y
                })
        }),
        "{name} params.json: its walls and ceiling go round the screen and seats"
    );
    let embed = |file: &str| {
        let path = dir.join(file);
        assert!(path.exists(), "{} is missing", path.display());
        format!("include_bytes!({:?})", path.display().to_string())
    };
    let textures: Vec<String> = [
        "cinema-hall.jpg",
        "props.jpg",
        "near.jpg",
        "sky.png",
        "detail.png",
    ]
    .into_iter()
    .filter(|file| *file == "cinema-hall.jpg" || dir.join(file).exists())
    .map(|file| {
        let own = file.replace(".jpg", "-own.jpg");
        let own = if own != file && dir.join(&own).exists() {
            format!("Some({})", embed(&own))
        } else {
            "None".to_string()
        };
        format!("({}, {own})", embed(file))
    })
    .collect();
    let film = if dir.join("film.bin").exists() {
        format!("Some({})", embed("film.bin"))
    } else {
        "None".to_string()
    };
    let seats: Vec<String> = room.seats.iter().map(|s| format!("{s:?}")).collect();
    let screens: Vec<String> = room
        .screens
        .iter()
        .map(|s| {
            format!(
                "ScreenSize {{ width: {:?}, height: {:?}, center: {:?}, mesh: {} }}",
                s.width, s.height, s.center, s.mesh
            )
        })
        .collect();
    format!(
        r#"Some(CinemaAsset {{
            geometry: {},
            film: {film},
            film_gain: {:?},
            textures: &[{}],
            screen_width: {:?},
            screen_height: {:?},
            screen_center: {:?},
            max_curvature: {:?},
            seats: &[{}],
            screens: &[{}],
            distances: {:?},
            yours: &{:?},
            sky: {:?},
            dimmed: {:?},
            near: {:?},
            walls: {},
        }})"#,
        embed("cinema.bin"),
        room.film_gain,
        textures.join(", "),
        room.screen_width,
        room.screen_height,
        room.screen_center,
        room.max_curvature,
        seats.join(", "),
        screens.join(", "),
        room.distances.map(|d| [d.nearest, d.farthest]),
        room.yours,
        room.sky,
        room.dimmed,
        room.near,
        room.walls.map_or("None".to_string(), |w| format!(
            "Some(Walls {{ side_x: {:?}, back_z: {:?}, ceiling_y: {:?} }})",
            w.side_wall_x, w.back_wall_z, w.ceiling_y,
        )),
    )
}
