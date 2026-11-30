//! The Start panel's account, Windows-selected links, and power button. The account moves to the header when the glass grows. Selected
//! links and power stay in the footer, while the search field stays in the island's row.

use super::*;
use crate::dock::grow_head::{AVATAR, Head, Layout, NAME_GAP};
use crate::dock::plan;

const SYSTEM_PLACE_BUTTON_SIDE: f32 = 36.0;
const SYSTEM_PLACE_ICON_SIDE: f32 = 18.0;
const SYSTEM_PLACE_BUTTON_RADIUS: f32 = 8.0;
const SYSTEM_PLACE_BUTTON_GAP: f32 = 8.0;

fn visible_place_face(place: rf_win::dock::visible_places::VisiblePlace) -> (L, &'static str) {
    use rf_win::dock::visible_places::VisiblePlace;
    match place {
        VisiblePlace::Settings => (L::Settings, t!("Ayarlar")),
        VisiblePlace::Explorer => (L::Folder, t!("Dosya Gezgini")),
        VisiblePlace::Documents => (L::FileText, t!("Belgeler")),
        VisiblePlace::Downloads => (L::Download, t!("İndirilenler")),
        VisiblePlace::Music => (L::Music, t!("Müzik")),
        VisiblePlace::Pictures => (L::Image, t!("Resimler")),
        VisiblePlace::Videos => (L::Video, t!("Videolar")),
        VisiblePlace::Network => (L::Network, t!("Ağ")),
        VisiblePlace::UserProfile => (L::User, t!("Kullanıcı")),
    }
}

fn fixed_place_argument(place: rf_win::dock::visible_places::VisiblePlace) -> Option<&'static str> {
    use rf_win::dock::visible_places::VisiblePlace;
    match place {
        VisiblePlace::Explorer => Some("shell:MyComputerFolder"),
        VisiblePlace::Network => Some("::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::StartView;
    use super::fixed_place_argument;
    use rf_win::dock::startpage::PANEL_W;
    use rf_win::dock::visible_places::VisiblePlace;

    #[test]
    fn explorer_and_network_keep_their_rustyfiles_arguments() {
        assert_eq!(fixed_place_argument(VisiblePlace::Explorer), Some("shell:MyComputerFolder"));
        assert_eq!(fixed_place_argument(VisiblePlace::Network), Some("::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}"));
        assert_eq!(fixed_place_argument(VisiblePlace::Documents), None);
    }

    #[test]
    fn all_visible_links_and_power_fit_at_mixed_display_scales() {
        let footer_width = StartView::footer_min_width(VisiblePlace::ALL.len(), true);
        assert_eq!(footer_width, 536.0);
        for dpi_scale in [1.0, 1.25, 2.0] {
            assert!(footer_width * dpi_scale <= PANEL_W * dpi_scale, "{dpi_scale}");
        }
    }

    #[test]
    fn grown_footer_keeps_all_links_and_power_inside_the_panel() {
        assert!(StartView::footer_min_width(VisiblePlace::ALL.len(), false) <= PANEL_W);
    }
}

impl StartView {
    /// The account: its round picture (or the initial in a disc until the picture has come, or when the account has none) and its name.
    /// `size` is the picture's side, `text` the name's size and `gap` the space between them, logical px.
    pub(super) fn account(&self, size: f32, text: f32, gap: f32, pal: Palette) -> Div {
        let initial = self.user.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        let picture = match &self.avatar {
            // (the radius is on the picture itself: a parent's overflow_hidden clips to a rectangle and would leave it square)
            Some(img) => div().size(px(size)).flex_shrink_0().child(gpui_kit::img(img.clone()).size(px(size)).rounded_full()).into_any_element(),
            None => div()
                .size(px(size))
                .flex_shrink_0()
                .rounded_full()
                .bg(pal.field_fill().hsla())
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size * 13.0 / 28.0))
                .text_color(pal.text_secondary().hsla())
                .child(initial)
                .into_any_element(),
        };
        h_flex().flex_1().min_w_0().gap(px(gap)).items_center().child(picture).child(div().min_w_0().truncate().text_size(px(text)).child(self.user.clone()))
    }

    /// The gear: Windows' Settings (as the gear of Windows' own Start does; rustyfiles' settings are in its own window).
    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        crate::dock::panel_parts::open_uri("ms-settings:");
        self.finish(cx);
    }

    pub(super) fn open_system_place(&mut self, place: rf_win::dock::visible_places::VisiblePlace, cx: &mut Context<Self>) {
        use rf_win::dock::visible_places::VisiblePlace;
        if !self.live() {
            return;
        }
        if place == VisiblePlace::Settings {
            self.open_settings(cx);
            return;
        }
        let argument = if let Some(argument) = fixed_place_argument(place) {
            argument.to_string()
        } else {
            let folder = match place {
                VisiblePlace::Documents => rf_win::known::KnownFolder::Documents,
                VisiblePlace::Downloads => rf_win::known::KnownFolder::Downloads,
                VisiblePlace::Music => rf_win::known::KnownFolder::Music,
                VisiblePlace::Pictures => rf_win::known::KnownFolder::Pictures,
                VisiblePlace::Videos => rf_win::known::KnownFolder::Videos,
                VisiblePlace::UserProfile => rf_win::known::KnownFolder::Profile,
                VisiblePlace::Settings | VisiblePlace::Explorer | VisiblePlace::Network => return,
            };
            let Some(path) = folder.path() else { return };
            path.to_string_lossy().into_owned()
        };
        Self::let_it_come_forward();
        crate::dock::actions::run_rustyfiles(vec![argument]);
        self.finish(cx);
    }

    /// The power button: opens the power menu, closes it when it is open.
    pub(super) fn toggle_power(&mut self, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        self.app_menu = None;
        self.power_hi = 0;
        let toggled = self.power.toggled();
        self.set_power(toggled, cx);
    }

    /// A button of the bottom row: a square with a rounded plate that shows on hover, a keyboard stop and a tooltip.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn row_button(&self, id: &'static str, icon: L, on: bool, focus: &FocusHandle, tip: &'static str, side: f32, icon_size: f32, radius: f32, pal: Palette, theme: ThemePalette) -> Stateful<Div> {
        let (hover, pressed) = (pal.hover_fill().hsla(), pal.pressed_fill().hsla());
        let ring = theme.accent;
        div()
            .id(id)
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            // (room for the keyboard ring, which is the border's colour)
            .border_2()
            .border_color(transparent_black())
            .cursor_pointer()
            .track_focus(focus)
            .focus_visible(move |s| s.border_color(ring))
            .when(on, |d| d.bg(pressed))
            .when(!on, |d| d.hover(move |s| s.bg(hover)))
            .active(move |s| s.bg(pressed))
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
            .child(Icon::new(icon).size(px(icon_size)).text_color(pal.text().hsla()))
    }

    pub(super) fn render_footer(&mut self, include_account: bool, pal: Palette, theme: ThemePalette, cx: &mut Context<Self>) -> Div {
        let power_focus = self.power_focus.clone();
        let power_on = self.power != PowerMenu::Closed;
        let places: Vec<_> = self.visible_places.iter().copied().filter_map(|place| {
            let focus = self.visible_place_focus.get(&place)?;
            let (icon, tip) = visible_place_face(place);
            Some(
                self.row_button(
                    place.button_id(),
                    icon,
                    false,
                    focus,
                    tip,
                    SYSTEM_PLACE_BUTTON_SIDE,
                    SYSTEM_PLACE_ICON_SIDE,
                    SYSTEM_PLACE_BUTTON_RADIUS,
                    pal,
                    theme,
                )
                    .on_click(cx.listener(move |this, _, _, cx| this.open_system_place(place, cx))),
            )
        }).collect();
        let mut footer = h_flex().h(px(BOTTOM_H)).flex_shrink_0().px(px(PAD)).gap(px(SYSTEM_PLACE_BUTTON_GAP)).items_center();
        if include_account {
            footer = footer.child(self.account(AVATAR, 14.0, 12.0, pal));
        } else {
            footer = footer.child(div().flex_1().min_w_0());
        }
        footer
            .children(places)
            .child(
                self.row_button(
                    "start-power",
                    L::Power,
                    power_on,
                    &power_focus,
                    t!("Güç"),
                    SYSTEM_PLACE_BUTTON_SIDE,
                    SYSTEM_PLACE_ICON_SIDE,
                    SYSTEM_PLACE_BUTTON_RADIUS,
                    pal,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_power(cx))),
            )
    }

    /// The account at the top of the grown panel. `opacity` is the panel's content opacity.
    fn footer_min_width(visible_place_count: usize, include_account: bool) -> f32 {
        let action_button_count = visible_place_count as f32 + 1.0;
        let child_count = action_button_count + 1.0;
        let gap_count = child_count - 1.0;
        let account_width = if include_account { AVATAR + NAME_GAP } else { 0.0 };
        2.0 * PAD + action_button_count * SYSTEM_PLACE_BUTTON_SIDE + gap_count * SYSTEM_PLACE_BUTTON_GAP + account_width
    }

    pub(super) fn render_grown_head(&mut self, head: Head, opacity: f32, pal: Palette) -> AnyElement {
        div()
            .id("start-head")
            .relative()
            .w_full()
            .h(px(head.height))
            .flex_shrink_0()
            .opacity(opacity)
            // (the things are centred above the hairline, whose middle is `Head::centre`)
            .child(
                h_flex()
                    .absolute()
                    .top_0()
                    .left(px(head.side))
                    .right(px(head.side))
                    .h(px(head.line_y))
                    .items_center()
                    .child(self.account(head.avatar, head.name_text, head.name_gap, pal)),
            )
            // the hairline: the header's last pixel row, across the whole glass
            .child(div().absolute().left_0().right_0().top(px(head.line_y)).h(px(page::DIVIDER_H)).bg(pal.separator().hsla()))
            .into_any_element()
    }

    /// The panel's search field in the island's row: the island's own field (`left.rs`: a pill, the search picture, the text, in dock
    /// units times the dock's size) with the panel's input in it, at the rectangle `layout.field`. `alpha` is 0 until the glass runs (the
    /// island's own field is the one seen until then).
    ///
    /// A user's report: the word and the place to type moved when the field was pressed. The kit's input stood 10 px in from its
    /// own edge, drew its text at 14 px whatever the dock's size, and its placeholder in the theme's muted colour. So the input is
    /// given the dock's text size, its inset is taken back, and the word is drawn here, as the island draws it, while nothing is typed
    /// (the input's own placeholder is empty in this row, `sync_placeholder`). `grow` is the glass's progress: the field widens by it.
    pub(super) fn render_row_field(&mut self, layout: Layout, alpha: f32, grow: f32, pal: Palette, cx: &App) -> Div {
        let [x, y, _, h] = layout.field;
        let w = layout.field_width(grow);
        let k = layout.field_k;
        let secondary = pal.text_secondary().hsla();
        let word = self.input.read(cx).value().is_empty().then(|| {
            div().absolute().left_0().top_0().bottom_0().flex().items_center().text_size(px(14. * k)).text_color(secondary).child(placeholder_for(FieldAt::Bottom))
        });
        h_flex()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .px(px(plan::FIELD_PAD_X * k))
            .gap(px(plan::FIELD_GAP * k))
            .items_center()
            .rounded_full()
            .bg(pal.field_fill().hsla())
            .opacity(alpha)
            .child(Icon::new(L::Search).size(px(plan::FIELD_ICON * k)).flex_shrink_0().text_color(secondary))
            .child(
                div().relative().flex_1().min_w_0().h_full().flex().items_center().children(word).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .ml(px(-crate::dock::grow_head::INPUT_INSET))
                        .child(gpui_kit::component::Sizable::with_size(Input::new(&self.input).appearance(false), gpui_kit::component::Size::Size(px(16. * k)))),
                ),
            )
    }
}
