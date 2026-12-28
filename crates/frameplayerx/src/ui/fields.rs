//! Text fields of the forms, a password's with an eye to show it.

use super::icons;
use super::keyboard::latin_field;
use super::theme::{self, Weight};
use super::widgets::{self, Tip};
use egui::Vec2;

/// A field for an address, a user name or a password.
pub(super) fn text_field(ui: &mut egui::Ui, value: &mut String, hint: &str, masked: bool) {
    let field = form_field(ui, value, hint, masked);
    latin_field(&field);
}

/// A field for a name, in any language.
pub(super) fn name_field(ui: &mut egui::Ui, value: &mut String, hint: &str) {
    form_field(ui, value, hint, false);
}

fn form_field(ui: &mut egui::Ui, value: &mut String, hint: &str, masked: bool) -> egui::Response {
    const EYE: f32 = 36.0;
    let id = ui.next_auto_id().with("eye");
    let mut eye = Eye::of(ui, id, value, masked);
    let mut margin = egui::Margin::symmetric(12, 9);
    if eye.offered {
        margin.right += EYE as i8;
    }
    let field = ui.add(
        egui::TextEdit::singleline(value)
            .margin(margin)
            .password(masked && !eye.open)
            .hint_text(hint)
            .font(theme::font(Weight::Regular, 17.0))
            .desired_width(460.0 + 24.0 - margin.sum().x),
    );
    if eye.offered {
        let at = egui::Rect::from_center_size(
            field.rect.right_center() - Vec2::new(6.0 + EYE / 2.0, 0.0),
            Vec2::splat(EYE),
        );
        let mut over = ui.new_child(egui::UiBuilder::new().max_rect(at));
        let (icon, tip) = if eye.open {
            (icons::EYE_SLASH, tr!("password-hide"))
        } else {
            (icons::EYE, tr!("password-show"))
        };
        if widgets::icon_button(&mut over, icon, EYE, false)
            .tip(tip)
            .clicked()
        {
            eye.open = !eye.open;
        }
    }
    if masked {
        ui.data_mut(|d| d.insert_temp(id, eye));
    }
    field
}

/// A password field's eye, which shows what was typed in it. A password
/// saved earlier is never shown: there is no eye until the field has been
/// emptied.
#[derive(Clone, Copy, Default)]
struct Eye {
    offered: bool,
    open: bool,
    /// The field has been empty since the page opened.
    emptied: bool,
    /// The pass it was last drawn in: one drawn again later starts afresh.
    drawn: u64,
}

impl Eye {
    fn of(ui: &egui::Ui, id: egui::Id, value: &str, masked: bool) -> Eye {
        if !masked {
            return Eye::default();
        }
        let now = ui.ctx().cumulative_pass_nr();
        let mut eye = ui
            .data(|d| d.get_temp::<Eye>(id))
            .filter(|eye| now <= eye.drawn + 1)
            .unwrap_or_default();
        eye.drawn = now;
        eye.emptied |= value.is_empty();
        eye.offered = eye.emptied && !value.is_empty();
        eye.open &= eye.offered;
        eye
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paints a password field, as it stands in a panel of its own; returns
    /// what it shows.
    fn painted(ctx: &egui::Context, value: &mut String, click: Option<egui::Pos2>) -> String {
        let button = |pressed| egui::Event::PointerButton {
            pos: click.unwrap_or_default(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut shown = String::new();
        let steps = match click {
            Some(at) => vec![
                vec![egui::Event::PointerMoved(at)],
                vec![button(true)],
                vec![button(false)],
                vec![],
            ],
            None => vec![vec![]],
        };
        for events in steps {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(600.0, 100.0),
                )),
                events,
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| text_field(ui, value, "", true));
            });
            shown = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect();
        }
        shown
    }

    #[test]
    fn the_eye_shows_a_typed_password_and_never_a_saved_one() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let on_eye = Some(egui::pos2(484.0 - 24.0, 20.0));
        // Made at run time, for code scanning.
        let typed = std::process::id().to_string();
        let saved = format!("saved{typed}");

        let mut value = saved.clone();
        let shown = painted(&ctx, &mut value, on_eye);
        assert!(!shown.contains(icons::EYE) && !shown.contains(&saved));
        value.push('x');
        let shown = painted(&ctx, &mut value, on_eye);
        assert!(!shown.contains(icons::EYE), "still holds the saved one");

        value.clear();
        assert!(!painted(&ctx, &mut value, None).contains(icons::EYE));
        value = typed.clone();
        let shown = painted(&ctx, &mut value, None);
        assert!(shown.contains(icons::EYE) && !shown.contains(&typed));
        assert!(painted(&ctx, &mut value, on_eye).contains(&typed));
        assert!(!painted(&ctx, &mut value, on_eye).contains(&typed));

        // Shown, then the page is left and opened again: hidden, and as
        // saved as any other.
        assert!(painted(&ctx, &mut value, on_eye).contains(&typed));
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let shown = painted(&ctx, &mut value, None);
        assert!(!shown.contains(icons::EYE) && !shown.contains(&typed));
    }
}
