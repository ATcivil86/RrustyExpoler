//! Settings -> Dock: expandable card for per-element sizing and clock layout inside the left and right side islands.
//!
//! Clicking the card expands independent percentage sliders for both the right island (clock & date size, place clock at right edge,
//! extra space before clock, status icons, bell, tray icons) and the left island (Start button, search bar, weather). Every value
//! defaults to 100% (gap 0, clock before bell) so the stock Dock layout is untouched until changed.

use std::rc::Rc;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::settings::{self, Settings, SideElements};
use crate::settings_view::{SliderSpec, button, expander, hg_focus, slider_dragged, slider_for, slider_frozen, sub, sw, switch};
use crate::t;
use crate::theme::Palette;

// Slider IDs (0..=4 are HyperGlass, 5 is dock_size, 6 is reserved for overall side-island size).
const ID_START: usize = 7;
const ID_SEARCH: usize = 8;
const ID_WEATHER: usize = 9;
const ID_TRAY: usize = 10;
const ID_STATUS: usize = 11;
const ID_CLOCK: usize = 12;
const ID_BELL: usize = 13;
const ID_CLOCK_GAP: usize = 14;

fn px_text(v: u8) -> String {
    format!("{v} px")
}

/// Converts a percentage (`min..=max` in steps of 5) to a slider position (`0..=(max-min)/5`).
fn pct_to_pos(val: u8, min: u8, max: u8) -> u8 {
    let clamped = val.clamp(min, max);
    ((clamped - min) + 2) / 5
}

fn pos_to_pct(pos: u8, min: u8, max: u8) -> u8 {
    (min + pos.saturating_mul(5)).min(max)
}

/// Builds a percentage slider row control (live when `enabled`, frozen when disabled).
#[allow(clippy::too_many_arguments)]
fn pct_slider(
    id: usize,
    min: u8,
    max: u8,
    value: u8,
    enabled: bool,
    p: &Palette,
    get: fn(&Settings) -> u8,
    set: fn(&mut Settings, u8),
    cx: &mut App,
) -> AnyElement {
    let positions = (max - min) / 5;
    let pos = pct_to_pos(value, min, max);
    let track = if enabled {
        let focus = hg_focus(cx, id);
        let dragging = slider_dragged(cx, id);
        let spec = SliderSpec {
            id,
            max: positions,
            big: 2,
            get: Rc::new(move |cx| pct_to_pos(get(cx.global::<Settings>()), min, max)),
            apply: Rc::new(move |pos, cx| {
                let next = pos_to_pct(pos, min, max);
                if get(cx.global::<Settings>()) != next {
                    settings::update_live(cx, move |s| set(s, next));
                }
            }),
            release: Some(Rc::new(|cx| settings::update(cx, |_| {}))),
        };
        slider_for(spec, p, pos, focus, dragging)
    } else {
        slider_frozen(p, pos, positions)
    };
    let shown = value.clamp(min, max);
    h_flex()
        .gap_3()
        .items_center()
        .child(track)
        .child(
            div()
                .w(px(44.))
                .flex_shrink_0()
                .text_right()
                .text_sm()
                .text_color(p.text_secondary)
                .when(!enabled, |d| d.opacity(0.5))
                .child(crate::i18n::pct(f32::from(shown))),
        )
        .into_any_element()
}

/// Builds the 0..=24 px slider for extra spacing before the clock.
fn gap_slider(value: u8, enabled: bool, p: &Palette, cx: &mut App) -> AnyElement {
    let max = SideElements::GAP_MAX;
    let clamped = value.min(max);
    let track = if enabled {
        let focus = hg_focus(cx, ID_CLOCK_GAP);
        let dragging = slider_dragged(cx, ID_CLOCK_GAP);
        let spec = SliderSpec {
            id: ID_CLOCK_GAP,
            max,
            big: 4,
            get: Rc::new(move |cx| cx.global::<Settings>().dock_side_elements.clock_gap.min(max)),
            apply: Rc::new(move |pos, cx| {
                let next = pos.min(max);
                if cx.global::<Settings>().dock_side_elements.clock_gap != next {
                    settings::update_live(cx, move |s| s.dock_side_elements.clock_gap = next);
                }
            }),
            release: Some(Rc::new(|cx| settings::update(cx, |_| {}))),
        };
        slider_for(spec, p, clamped, focus, dragging)
    } else {
        slider_frozen(p, clamped, max)
    };
    h_flex()
        .gap_3()
        .items_center()
        .child(track)
        .child(
            div()
                .w(px(44.))
                .flex_shrink_0()
                .text_right()
                .text_sm()
                .text_color(p.text_secondary)
                .when(!enabled, |d| d.opacity(0.5))
                .child(px_text(clamped)),
        )
        .into_any_element()
}

/// Renders the expandable "Side island elements" card on the Dock settings page.
pub(crate) fn card(p: &Palette, s: &Settings, cx: &mut App) -> AnyElement {
    let live_dock = s.dock_enabled;
    let el = s.dock_side_elements;
    let elems_dirty = !el.is_default();

    let clock_ctrl = pct_slider(
        ID_CLOCK,
        SideElements::CLOCK_MIN,
        SideElements::CLOCK_MAX,
        el.clock,
        live_dock,
        p,
        |s| s.dock_side_elements.clock,
        |s, v| s.dock_side_elements.clock = v,
        cx,
    );
    let clock_right_ctrl = if live_dock {
        sw("dock-clock-right", p, el.clock_right, |s, v| s.dock_side_elements.clock_right = v)
    } else {
        div().opacity(0.45).child(switch("dock-clock-right", p, el.clock_right, |_, _| {})).into_any_element()
    };
    let clock_gap_ctrl = gap_slider(el.clock_gap, live_dock, p, cx);
    let status_ctrl = pct_slider(
        ID_STATUS,
        SideElements::ELEM_MIN,
        SideElements::ELEM_MAX,
        el.status,
        live_dock,
        p,
        |s| s.dock_side_elements.status,
        |s, v| s.dock_side_elements.status = v,
        cx,
    );
    let bell_ctrl = pct_slider(
        ID_BELL,
        SideElements::ELEM_MIN,
        SideElements::ELEM_MAX,
        el.bell,
        live_dock,
        p,
        |s| s.dock_side_elements.bell,
        |s, v| s.dock_side_elements.bell = v,
        cx,
    );
    let tray_ctrl = pct_slider(
        ID_TRAY,
        SideElements::ELEM_MIN,
        SideElements::ELEM_MAX,
        el.tray,
        live_dock,
        p,
        |s| s.dock_side_elements.tray,
        |s, v| s.dock_side_elements.tray = v,
        cx,
    );
    let start_ctrl = pct_slider(
        ID_START,
        SideElements::ELEM_MIN,
        SideElements::ELEM_MAX,
        el.start,
        live_dock,
        p,
        |s| s.dock_side_elements.start,
        |s, v| s.dock_side_elements.start = v,
        cx,
    );
    let search_ctrl = pct_slider(
        ID_SEARCH,
        SideElements::ELEM_MIN,
        SideElements::ELEM_MAX,
        el.search,
        live_dock,
        p,
        |s| s.dock_side_elements.search,
        |s, v| s.dock_side_elements.search = v,
        cx,
    );
    let weather_ctrl = pct_slider(
        ID_WEATHER,
        SideElements::ELEM_MIN,
        SideElements::ELEM_MAX,
        el.weather,
        live_dock,
        p,
        |s| s.dock_side_elements.weather,
        |s, v| s.dock_side_elements.weather = v,
        cx,
    );
    let reset_elems: AnyElement = if live_dock && elems_dirty {
        button("dock-side-elems-reset", p, t!("Öğeleri sıfırla"), |_, cx| {
            settings::update(cx, |s| s.dock_side_elements = SideElements::default());
        })
    } else {
        div()
            .h(px(30.))
            .px_3()
            .flex()
            .items_center()
            .rounded(crate::theme::RADIUS_SM)
            .border_1()
            .border_color(p.border)
            .text_sm()
            .text_color(p.text_secondary)
            .opacity(0.45)
            .child(t!("Öğeleri sıfırla"))
            .into_any_element()
    };

    let card_el = expander(
        "dock-side-elements",
        p,
        L::SlidersHorizontal,
        t!("Yan ada öğeleri"),
        Some(t!("Sol ve sağ adalardaki öğelerin (saat, durum simgeleri, arama, hava durumu) boyutunu ve saat yerleşimini ayrı ayrı ayarlayın.")),
        None,
        move || {
            vec![
                sub(
                    p,
                    t!("Saat ve tarih boyutu"),
                    Some(t!("Sağ adadaki saat ve tarih yazısını bağımsız olarak büyütür ya da küçültür.")),
                    clock_ctrl,
                ),
                sub(
                    p,
                    t!("Saati sağ kenara al"),
                    Some(t!("Saat ve tarihi bildirim zilinin sağına, adanın en sağ ucuna taşır.")),
                    clock_right_ctrl,
                ),
                sub(
                    p,
                    t!("Saat önü boşluk"),
                    Some(t!("Saati diğer düğmelerden sağa doğru ayırmak için önüne ekstra boşluk ekler.")),
                    clock_gap_ctrl,
                ),
                sub(
                    p,
                    t!("Durum simgeleri boyutu"),
                    Some(t!("Ses, ağ, giriş dili, pil, güvenlik ve çıkar düğmelerinin boyutu.")),
                    status_ctrl,
                ),
                sub(
                    p,
                    t!("Bildirim zili boyutu"),
                    Some(t!("Sağ adadaki bildirim zili düğmesinin boyutu.")),
                    bell_ctrl,
                ),
                sub(
                    p,
                    t!("Tepsi simgeleri boyutu"),
                    Some(t!("Uygulamaların sistem tepsisi simgeleri ve gizli simgeler okunun boyutu.")),
                    tray_ctrl,
                ),
                sub(
                    p,
                    t!("Başlat düğmesi boyutu"),
                    Some(t!("Sol adadaki Başlat logosu düğmesinin boyutu.")),
                    start_ctrl,
                ),
                sub(
                    p,
                    t!("Arama alanı boyutu"),
                    Some(t!("Sol adadaki arama kutusunun ya da arama düğmesinin boyutu.")),
                    search_ctrl,
                ),
                sub(
                    p,
                    t!("Hava durumu boyutu"),
                    Some(t!("Sol adadaki hava durumu simgesi, sıcaklık ve açıklama yazısının boyutu.")),
                    weather_ctrl,
                ),
                h_flex().pl(px(56.)).pr_4().py_2().justify_end().child(reset_elems).into_any_element(),
            ]
        },
        cx,
    );

    if live_dock {
        card_el
    } else {
        div().opacity(0.55).child(card_el).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ID_BELL, ID_CLOCK, ID_CLOCK_GAP, ID_SEARCH, ID_START, ID_STATUS, ID_TRAY, ID_WEATHER, pct_to_pos, pos_to_pct};

    #[test]
    fn slider_ids_are_distinct_and_after_dock_size() {
        let ids = [ID_START, ID_SEARCH, ID_WEATHER, ID_TRAY, ID_STATUS, ID_CLOCK, ID_BELL, ID_CLOCK_GAP];
        let set: std::collections::HashSet<usize> = ids.iter().copied().collect();
        assert_eq!(set.len(), ids.len());
        assert!(ids.iter().all(|&id| id > super::super::size_slider::SLIDER_ID));
    }

    #[test]
    fn percent_slider_positions_round_trip() {
        for pct in (60..=140).step_by(5) {
            let pos = pct_to_pos(pct, 60, 140);
            assert_eq!(pos_to_pct(pos, 60, 140), pct);
        }
        for pct in (70..=150).step_by(5) {
            let pos = pct_to_pos(pct, 70, 150);
            assert_eq!(pos_to_pct(pos, 70, 150), pct);
        }
    }
}
