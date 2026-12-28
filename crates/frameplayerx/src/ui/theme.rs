//! Look and feel: layered blue-black surfaces, one accent, Inter for text and
//! Phosphor for icons, sized for pointing with a controller ray at arm's
//! length. Colors and type come from here; components from `widgets`.

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke,
    TextStyle, Visuals,
};
use std::sync::Arc;

// Surfaces, darkest first.
pub const BG: Color32 = Color32::from_rgb(13, 16, 21);
pub const SURFACE: Color32 = Color32::from_rgb(22, 27, 34);
pub const SURFACE_2: Color32 = Color32::from_rgb(31, 37, 46);
pub const SURFACE_3: Color32 = Color32::from_rgb(43, 51, 62);
/// Hairlines: dividers and card edges.
pub const STROKE: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);

// Text.
pub const TEXT: Color32 = Color32::from_rgb(236, 240, 244);
pub const TEXT_2: Color32 = Color32::from_rgb(150, 160, 174);
pub const TEXT_3: Color32 = Color32::from_rgb(104, 114, 128);

// Accent and status.
pub const ACCENT: Color32 = Color32::from_rgb(26, 159, 255);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(77, 182, 255);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(16, 128, 214);
pub const OK: Color32 = Color32::from_rgb(92, 196, 110);
pub const WARN: Color32 = Color32::from_rgb(242, 182, 64);
pub const ERROR: Color32 = Color32::from_rgb(242, 88, 94);

// The logo's colours (assets/logo.svg): the left eye and the right, and
// its square, top to bottom.
pub const LOGO_BLUE: Color32 = Color32::from_rgb(92, 160, 255);
/// Profiles' colours ([`crate::profiles::Profile::colour`]), each dark
/// enough for a white initial.
pub const PROFILE: [Color32; crate::profiles::COLOURS as usize] = [
    Color32::from_rgb(38, 120, 220),
    Color32::from_rgb(214, 72, 92),
    Color32::from_rgb(40, 150, 100),
    Color32::from_rgb(196, 110, 24),
    Color32::from_rgb(128, 82, 214),
    Color32::from_rgb(20, 140, 160),
    Color32::from_rgb(200, 64, 160),
    Color32::from_rgb(104, 116, 132),
];
pub const LOGO_VIOLET: Color32 = Color32::from_rgb(170, 110, 255);
pub const LOGO_SQUARE_TOP: Color32 = Color32::from_rgb(20, 26, 51);
pub const LOGO_SQUARE_BOTTOM: Color32 = Color32::from_rgb(43, 26, 94);

/// Text weights; each is Inter with Phosphor icons as a fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    SemiBold,
    Bold,
}

impl Weight {
    fn family(self) -> FontFamily {
        match self {
            Weight::Regular => FontFamily::Proportional,
            Weight::Medium => FontFamily::Name("medium".into()),
            Weight::SemiBold => FontFamily::Name("semibold".into()),
            Weight::Bold => FontFamily::Name("bold".into()),
        }
    }
}

pub fn font(weight: Weight, size: f32) -> FontId {
    FontId::new(size, weight.family())
}

/// Phosphor's filled weight, for icons that should read as solid (play).
pub fn icon_fill(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icon-fill".into()))
}

/// Phosphor's regular (outline) weight.
pub fn icon(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icon".into()))
}

pub fn title() -> TextStyle {
    TextStyle::Name("title".into())
}

pub fn subhead() -> TextStyle {
    TextStyle::Name("subhead".into())
}

pub const INTER_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
pub const INTER_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");

/// A font's bytes, and the face in them.
type Face = (&'static [u8], u32);

/// Fonts for Chinese, Japanese and Korean text, regular and bold: none is
/// built in, as SteamOS ships Noto Sans CJK and Windows has its own. Read
/// once, for every panel.
struct Cjk {
    japanese: [Face; 2],
    simplified: [Face; 2],
    traditional: [Face; 2],
    /// Where the others don't have it.
    korean: Option<[Face; 2]>,
}

static CJK: std::sync::LazyLock<Option<Cjk>> = std::sync::LazyLock::new(|| {
    let cjk = load_cjk();
    if cjk.is_none() {
        log::info!("no CJK font: Chinese, Japanese and Korean text shows as boxes");
    }
    cjk
});

#[cfg(not(windows))]
fn load_cjk() -> Option<Cjk> {
    // fontconfig's file and face for a family, when it has that family.
    let find = |pattern: &str| {
        let out = std::process::Command::new("fc-match")
            .args(["-f", "%{file}\n%{index}\n%{family[0]}", pattern])
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let mut lines = text.lines();
        let (file, index, family) = (lines.next()?, lines.next()?, lines.next()?);
        // The higher bits pick a weight of a variable font, such as Fedora's,
        // which egui can't: it draws the font's own, a thin one.
        let index = index.parse::<u32>().ok().map(|i| i & 0xffff);
        family
            .starts_with("Noto Sans CJK")
            .then(|| (file.to_string(), index))
    };
    let (regular, japanese) = find("Noto Sans CJK JP")?;
    let (_, simplified) = find("Noto Sans CJK SC")?;
    let (_, traditional) = find("Noto Sans CJK TC")?;
    let bold = find("Noto Sans CJK JP:bold").map_or(regular.clone(), |b| b.0);
    let read = |path: &str| -> Option<&'static [u8]> {
        Some(Box::leak(std::fs::read(path).ok()?.into_boxed_slice()))
    };
    let regular_bytes = read(&regular)?;
    let bold_bytes = if bold == regular {
        regular_bytes
    } else {
        read(&bold).unwrap_or(regular_bytes)
    };
    let faces = |index: Option<u32>| [regular_bytes, bold_bytes].map(|b| (b, index.unwrap_or(0)));
    Some(Cjk {
        japanese: faces(japanese),
        simplified: faces(simplified),
        traditional: faces(traditional),
        korean: None,
    })
}

#[cfg(windows)]
fn load_cjk() -> Option<Cjk> {
    let find = |family: &str, regular: &str, bold: &str| {
        let regular = crate::platform::win::fonts::face(regular, family)?;
        let bold = crate::platform::win::fonts::face(bold, family).unwrap_or(regular);
        Some([regular, bold])
    };
    Some(Cjk {
        japanese: find("Yu Gothic UI", "YuGothM.ttc", "YuGothB.ttc")?,
        simplified: find("Microsoft YaHei UI", "msyh.ttc", "msyhbd.ttc")?,
        traditional: find("Microsoft JhengHei UI", "msjh.ttc", "msjhbd.ttc")?,
        korean: find("Malgun Gothic", "malgun.ttf", "malgunbd.ttf"),
    })
}

fn fonts() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let fallbacks: Vec<String> = defs.families[&FontFamily::Proportional].clone();
    let mut add = |name: &str, bytes: &'static [u8]| {
        defs.font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add("inter", INTER_REGULAR);
    add(
        "inter-medium",
        include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    );
    add("inter-semibold", INTER_SEMIBOLD);
    add(
        "inter-bold",
        include_bytes!("../../assets/fonts/Inter-Bold.ttf"),
    );
    add(
        "phosphor",
        include_bytes!("../../assets/fonts/Phosphor.ttf"),
    );
    add(
        "phosphor-fill",
        include_bytes!("../../assets/fonts/Phosphor-Fill.ttf"),
    );
    // The interface's language picks which forms come first of the
    // characters Chinese and Japanese share.
    let mut cjk_names: [Vec<String>; 2] = Default::default();
    if let Some(c) = CJK.as_ref() {
        let first = match crate::i18n::current() {
            "zh-CN" => [("sc", c.simplified), ("jp", c.japanese)],
            "zh-TW" => [("tc", c.traditional), ("jp", c.japanese)],
            _ => [("jp", c.japanese), ("sc", c.simplified)],
        };
        for (form, faces) in first.into_iter().chain(c.korean.map(|k| ("ko", k))) {
            for (weight, (bytes, index)) in faces.into_iter().enumerate() {
                let name = format!("cjk-{form}-{weight}");
                // egui panics on one it can't read.
                if let Err(e) = ab_glyph::FontRef::try_from_slice_and_index(bytes, index) {
                    log::warn!("font {name}: {e}");
                    continue;
                }
                let mut data = FontData::from_static(bytes);
                data.index = index;
                defs.font_data.insert(name.clone(), Arc::new(data));
                cjk_names[weight].push(name);
            }
        }
    }
    let chain = |first: &str, bold: bool| {
        let mut v = vec![first.to_string(), "phosphor".to_string()];
        v.extend(cjk_names[bold as usize].iter().cloned());
        v.extend(fallbacks.iter().cloned());
        v
    };
    defs.families
        .insert(FontFamily::Proportional, chain("inter", false));
    defs.families.insert(
        FontFamily::Name("medium".into()),
        chain("inter-medium", false),
    );
    defs.families.insert(
        FontFamily::Name("semibold".into()),
        chain("inter-semibold", true),
    );
    defs.families
        .insert(FontFamily::Name("bold".into()), chain("inter-bold", true));
    defs.families
        .insert(FontFamily::Name("icon".into()), vec!["phosphor".into()]);
    defs.families.insert(
        FontFamily::Name("icon-fill".into()),
        vec!["phosphor-fill".into()],
    );
    if let Some(mono) = defs.families.get_mut(&FontFamily::Monospace) {
        mono.push("phosphor".into());
    }
    defs
}

/// The fonts, for the interface's language.
pub fn set_fonts(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
}

pub fn apply(ctx: &egui::Context) {
    set_fonts(ctx);
    super::widgets::set_dimensional(ctx, true);
    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Small, font(Weight::Regular, 15.0)),
        (TextStyle::Body, font(Weight::Regular, 18.0)),
        (TextStyle::Button, font(Weight::Medium, 18.0)),
        (TextStyle::Heading, font(Weight::SemiBold, 28.0)),
        (
            TextStyle::Monospace,
            FontId::new(16.0, FontFamily::Monospace),
        ),
        (title(), font(Weight::Bold, 40.0)),
        (subhead(), font(Weight::SemiBold, 22.0)),
    ]
    .into();
    let s = &mut style.spacing;
    s.item_spacing = egui::vec2(10.0, 10.0);
    s.button_padding = egui::vec2(16.0, 10.0);
    s.interact_size = egui::vec2(44.0, 44.0);
    s.slider_width = 280.0;
    s.slider_rail_height = 6.0;
    s.icon_width = 22.0;
    s.icon_spacing = 10.0;
    s.menu_margin = egui::Margin::same(10);
    s.window_margin = egui::Margin::same(16);
    // Wide enough to take a press from a laser, which a trigger pull alone
    // moves about 15 points; a thin line until pointed at. Its strip is
    // kept clear, so a press there is the bar's and never a list's drag.
    s.scroll.bar_width = 24.0;
    s.scroll.floating = true;
    s.scroll.floating_allocated_width = s.scroll.bar_width;
    // The handle takes the widget fills below, grey-blue and the accent while
    // held; in the text colours a widened bar was a white slab.
    s.scroll.foreground_color = false;
    s.scroll.active_handle_opacity = 1.0;
    style.interaction.tooltip_delay = 0.5;
    // Only text boxes select text: labels are for reading and pointing past.
    style.interaction.selectable_labels = false;
    style.visuals = visuals();
    ctx.set_style(style);
}

fn visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0_f32, STROKE);
    v.window_corner_radius = CornerRadius::same(16);
    v.window_shadow = Shadow {
        offset: [0, 10],
        blur: 30,
        spread: 0,
        color: Color32::from_black_alpha(140),
    };
    v.popup_shadow = v.window_shadow;
    v.menu_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = Color32::from_rgb(9, 11, 15);
    v.text_edit_bg_color = Some(SURFACE_2);
    v.faint_bg_color = SURFACE;
    v.code_bg_color = SURFACE_2;
    v.hyperlink_color = ACCENT_HOVER;
    v.warn_fg_color = WARN;
    v.error_fg_color = ERROR;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.5_f32, Color32::WHITE);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.striped = false;

    let r = CornerRadius::same(10);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, STROKE);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(214, 220, 228));
    w.inactive.bg_fill = TEXT_3;
    w.inactive.weak_bg_fill = SURFACE_2;
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.5_f32, TEXT);
    w.hovered.bg_fill = TEXT_2;
    w.hovered.weak_bg_fill = SURFACE_3;
    w.hovered.bg_stroke = Stroke::new(1.5_f32, Color32::from_white_alpha(70));
    w.hovered.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    w.hovered.expansion = 1.0;
    w.active.bg_fill = ACCENT;
    w.active.weak_bg_fill = ACCENT_PRESSED;
    w.active.bg_stroke = Stroke::new(1.5_f32, ACCENT_HOVER);
    w.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    w.active.expansion = 1.0;
    w.open = w.hovered;
    for s in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        s.corner_radius = r;
    }
    v
}

#[cfg(test)]
mod tests {
    /// Labels can't be selected like text; only text boxes select text.
    #[test]
    fn labels_are_not_selectable() {
        let ctx = egui::Context::default();
        super::apply(&ctx);
        assert!(!ctx.style().interaction.selectable_labels);
    }

    /// Every symbol the UI draws must exist in the fonts.
    #[test]
    fn icons_have_glyphs() {
        let ctx = egui::Context::default();
        super::apply(&ctx);
        let _ = ctx.run(Default::default(), |_| {});
        let mut used = String::new();
        for src in [
            include_str!("library.rs"),
            include_str!("player/adjust.rs"),
            include_str!("player/background.rs"),
            include_str!("player/bar.rs"),
            include_str!("player/format.rs"),
            include_str!("player/mod.rs"),
            include_str!("player/picture.rs"),
            include_str!("player/prompts.rs"),
            include_str!("player/seek.rs"),
            include_str!("player/subtitle_style.rs"),
            include_str!("player/subtitles.rs"),
            include_str!("player/timing.rs"),
            include_str!("player/tracks.rs"),
            include_str!("sources.rs"),
            include_str!("settings.rs"),
            include_str!("keyboard.rs"),
            include_str!("widgets.rs"),
        ] {
            // Not the tests: they type Chinese and Japanese, whose fonts come
            // with SteamOS and aren't on every machine.
            let drawn = src.split("#[cfg(test)]").next().unwrap_or(src);
            used.extend(drawn.chars().filter(|c| !c.is_ascii()));
        }
        let icons = include_str!("icons.rs");
        for line in icons.lines() {
            if let Some(hex) = line.split("\\u{").nth(1).and_then(|r| r.split('}').next())
                && let Some(c) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            {
                used.push(c);
            }
        }
        let missing: String = ctx.fonts(|f| {
            used.chars()
                .filter(|c| !f.has_glyph(&egui::FontId::proportional(20.0), *c))
                .collect()
        });
        assert!(missing.is_empty(), "no glyph for {missing:?}");
        // The filled weight has the icons the UI draws solid.
        for c in ['\u{E3D0}', '\u{E39E}', '\u{E46A}'] {
            assert!(ctx.fonts(|f| f.has_glyph(&super::icon_fill(20.0), c)));
        }
    }
}
