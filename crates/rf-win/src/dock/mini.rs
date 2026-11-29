//! The mini dock (Settings > Dock > "Dock'u otomatik gizle": Küçülsün): instead of going away below the screen's edge while the pointer
//! is elsewhere, the dock stays where it is, a quarter of its size and half transparent, and grows back when the pointer comes near.
//! The user: the dock should "shrink to about 25% of its normal size and be semi-transparent", still there but out of the way, as a
//! third choice beside always shown and auto-hide. Pure rules, no window and no clock of their own: the app (`rf-app/src/dock/host.rs`,
//! the auto-hide watch) decides when the dock is small and eases `grow` between 0 (small) and 1 (the dock of today).
//!
//! WHAT IS SMALL. Each island's GLASS, by [`MINI_SCALE`] in both directions about the middle of its bottom edge: the three keep their
//! proportions, their places and their bottom line (as the thin dock's do), a short pill where each island stands. The islands'
//! contents are not drawn small (the clock's text would be 3 px high and the icons 11): they fade out in the first half of the
//! shrinking and in again in the second half of the growth ([`content_opacity`]), and the glass is [`MINI_OPACITY`] opaque while small
//! ([`glass_opacity`]). The windows never move or change their size: only the glass inside them, its opacity and the part of each
//! window that takes the pointer change (the pill alone, so a click beside it reaches the window behind), in the frames the thin dock
//! and the magnification already draw.
//!
//! THE BAND. With "Pencereler dock'un altına girmesin" on the mini dock reserves the small band ([`reserved_thickness`]): the tallest
//! pill (the middle island's) and the margins above and below it, as the full band is the full glass and its margins. A maximised
//! window then ends above the pills and nothing of it lies under the half-transparent glass, and the grown dock floats over the window
//! for the moment the pointer is at it, as the thin dock's full glass does (`thin::BandRule`). The full band would leave an empty strip
//! under every maximised window; no band at all would lay the pills over a window's lowest rows (a scroll bar, a status bar), and the
//! pointer going there would grow the dock over them. Like the thin band, it follows the setting alone and not the pointer: a window is
//! never resized because the pointer passed.
//!
//! NEAR. As with auto-hide, the pointer at the monitor's bottom edge grows the dock; so does the pointer on a pill or close to it
//! ([`reveals`]): the pills are there to be aimed at. The grown dock stays while the pointer is over its band or a panel of it is open,
//! and goes small again when it has been away for auto-hide's time (`host::autohide_decision`).

use super::layout::{MARGIN_BOTTOM, MIDDLE_HEIGHT, Rect, px};

/// How big the small dock's glass is, a share of its full size in each direction.
pub const MINI_SCALE: f32 = 0.25;
/// How opaque the small dock's glass is (the full dock's is 1).
pub const MINI_OPACITY: f32 = 0.5;
/// What the application desktop toolbar reserves while the dock is small: the middle island's small glass and the margin above and
/// below it, dock units (the full band is `layout::RESERVED_HEIGHT`, the thin one `thin::THIN_RESERVED_HEIGHT`).
pub const MINI_RESERVED_HEIGHT: f32 = MIDDLE_HEIGHT * MINI_SCALE + 2.0 * MARGIN_BOTTOM;
/// How far around a pill the pointer still makes the small dock grow, dock units: a pill is 12 to 18 units high, and a pointer that
/// was aimed at it and stopped a little short should still bring the dock.
pub const NEAR: f32 = 16.0;

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The share of its full size the glass has at `grow` (0: small, 1: the full dock).
pub fn scale(grow: f32) -> f32 {
    lerp(MINI_SCALE, 1.0, grow.clamp(0.0, 1.0))
}

/// How opaque the glass is at `grow`.
pub fn glass_opacity(grow: f32) -> f32 {
    lerp(MINI_OPACITY, 1.0, grow.clamp(0.0, 1.0))
}

/// How opaque the islands' contents are at `grow`: nothing in the lower half of the motion, then in with an ease, whole at the full
/// dock. A pill shows no icon and no text; the dock that grows shows them only once there is room for them.
pub fn content_opacity(grow: f32) -> f32 {
    super::magnify::ease_in_out((grow - 0.5) / 0.5)
}

/// The glass (x, y, w, h, device px in the island's window) at `grow`: the full glass `full` made smaller about the middle of its
/// bottom edge. At the full dock it is `full` itself, to the bit.
pub fn shrink(full: [f32; 4], grow: f32) -> [f32; 4] {
    if grow >= 1.0 {
        return full;
    }
    let s = scale(grow);
    let (w, h) = (full[2] * s, full[3] * s);
    [full[0] + (full[2] - w) / 2.0, full[1] + full[3] - h, w, h]
}

/// The small glass of an island whose full glass is `full` (device px, screen coordinates): where its pill is on the screen.
pub fn pill(full: Rect) -> Rect {
    let (w, h) = ((full.width() as f32 * MINI_SCALE).round() as i32, (full.height() as f32 * MINI_SCALE).round() as i32);
    let left = full.left + (full.width() - w) / 2;
    Rect::new(left, full.bottom - h, left + w, full.bottom)
}

/// The band's thickness in device px while the dock is small, for the dock unit.
pub fn reserved_thickness(unit: f32) -> i32 {
    px(MINI_RESERVED_HEIGHT, unit)
}

/// Whether the pointer at (`x`, `y`) makes the small dock grow because it is on one of the islands' pills or [`NEAR`] it: to the
/// sides and above each pill, and below it down to the monitor's last row (`monitor`). `full` are the islands' full glass rectangles;
/// all device px, screen coordinates. `band_top`: the top edge of the band the dock reserves (`None`: it reserves none). Above that
/// edge is the work area, where a maximised window has its lowest rows (a status bar, a scroll bar): the reach above a pill stops
/// there, or the pointer going for them would grow the dock over them, and the grown dock would stay while the pointer is over it.
pub fn reveals(x: i32, y: i32, full: &[Rect], monitor: Rect, unit: f32, band_top: Option<i32>) -> bool {
    let near = px(NEAR, unit);
    full.iter().map(|g| pill(*g)).any(|p| {
        let top = match band_top {
            Some(band) => (p.top - near).max(band.min(p.top)),
            None => p.top - near,
        };
        Rect::new(p.left - near, top, p.right + near, monitor.bottom).contains(x, y)
    })
}

/// Whether the islands' contents take the pointer at `grow` (0: small, 1: the full dock). Only at the full dock: while it is small or
/// still growing they are faded out or on their way in, and a press or a pause on a pill would reach an icon, the clock or a tray
/// icon nobody can see under it (an app brought forward or minimised, a panel, a drag, a preview of an icon not shown). Meanwhile
/// the pills take the pointer for themselves, and a press on one brings the dock up.
pub fn contents_take_pointer(grow: f32) -> bool {
    grow >= 1.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::layout::{self, Widths};

    const W: Widths = Widths { left: 330.0, middle: 600.0, right: 280.0 };

    #[test]
    fn the_full_dock_is_the_dock_of_today_to_the_bit() {
        let g = [52.0, 34.0, 600.0, 72.0];
        assert_eq!(shrink(g, 1.0), g);
        assert_eq!(shrink(g, 7.0), g, "out of range is full");
        assert_eq!((scale(1.0), glass_opacity(1.0), content_opacity(1.0)), (1.0, 1.0, 1.0));
    }

    #[test]
    fn the_small_glass_is_a_quarter_on_the_same_bottom_line_and_centre() {
        for g in [[52.0f32, 34.0, 600.0, 72.0], [4.0, 4.0, 330.0, 48.0], [10.5, 7.25, 911.0, 108.0]] {
            for k in 0..=20 {
                let grow = k as f32 / 20.0;
                let s = shrink(g, grow);
                assert!((s[1] + s[3] - (g[1] + g[3])).abs() < 1e-3, "the bottom edge stays at {grow}");
                assert!((s[0] + s[2] / 2.0 - (g[0] + g[2] / 2.0)).abs() < 1e-3, "the centre stays at {grow}");
                assert!(s[2] <= g[2] + 1e-3 && s[3] <= g[3] + 1e-3);
            }
            let small = shrink(g, 0.0);
            assert!((small[2] - g[2] * 0.25).abs() < 1e-3 && (small[3] - g[3] * 0.25).abs() < 1e-3, "{small:?}");
        }
        assert_eq!(MINI_SCALE, 0.25, "the user: about 25 % of its normal size");
    }

    #[test]
    fn the_glass_is_half_transparent_while_small_and_the_contents_come_in_only_once_there_is_room() {
        assert_eq!(glass_opacity(0.0), 0.5);
        assert_eq!(content_opacity(0.0), 0.0);
        assert_eq!(content_opacity(0.5), 0.0, "nothing in the lower half");
        assert!(content_opacity(0.75) > 0.0 && content_opacity(0.75) < 1.0);
        let (mut last_glass, mut last_content) = (0.0, 0.0);
        for k in 0..=50 {
            let grow = k as f32 / 50.0;
            let (g, c) = (glass_opacity(grow), content_opacity(grow));
            assert!(g >= last_glass && c >= last_content && (0.5..=1.0).contains(&g) && (0.0..=1.0).contains(&c), "{grow}");
            (last_glass, last_content) = (g, c);
        }
        // a value from nowhere is cut to the range
        assert_eq!(glass_opacity(-3.0), 0.5);
        assert_eq!(content_opacity(9.0), 1.0);
    }

    #[test]
    fn the_pill_on_the_screen_is_the_small_glass_in_whole_pixels() {
        for unit in [1.0f32, 1.25, 1.5, 2.0, 0.75 * 1.25] {
            let i = layout::islands(Rect::new(0, 0, 2560, 1392), unit, W);
            for g in [i.left, i.middle, i.right] {
                let p = pill(g);
                let s = shrink([g.left as f32, g.top as f32, g.width() as f32, g.height() as f32], 0.0);
                assert_eq!(p.bottom, g.bottom, "unit {unit}: on the island's own bottom line");
                assert!((p.left as f32 - s[0]).abs() <= 1.0 && (p.top as f32 - s[1]).abs() <= 1.0 && (p.width() as f32 - s[2]).abs() <= 1.0, "unit {unit}: {p:?} {s:?}");
                assert!(g.covers(&p));
            }
        }
    }

    #[test]
    fn the_small_band_holds_the_middle_pill_and_its_margins_and_is_the_thinnest_of_the_three() {
        assert_eq!(reserved_thickness(1.0), 26);
        for unit in [0.75f32, 0.85, 1.0, 1.25, 1.5, 1.5 * 1.4, 2.0] {
            let mini = reserved_thickness(unit);
            assert!(mini < super::super::thin::reserved_thickness(unit, true) && mini < layout::reserved_thickness(unit), "unit {unit}");
            // the middle pill and a margin above it fit the band: a maximised window does not touch it
            let i = layout::islands(Rect::new(0, 0, 2560, 1440), unit, W);
            let p = pill(i.middle);
            assert!(1440 - mini <= p.top - px(MARGIN_BOTTOM, unit) + 1, "unit {unit}: the band's top {} and the pill's {}", 1440 - mini, p.top);
        }
    }

    #[test]
    fn the_pointer_on_a_pill_or_near_it_or_below_it_grows_the_dock_and_elsewhere_it_does_not() {
        let monitor = Rect::new(0, 0, 2560, 1440);
        let i = layout::islands(monitor, 1.0, W);
        let full = [i.left, i.middle, i.right];
        let m = pill(i.middle);
        // on the middle pill, just above it, beside it within reach, under it at the screen's last row
        assert!(reveals(m.left + 5, m.top + 2, &full, monitor, 1.0, None));
        assert!(reveals((m.left + m.right) / 2, m.top - 15, &full, monitor, 1.0, None));
        assert!(reveals(m.right + 15, m.bottom - 1, &full, monitor, 1.0, None));
        assert!(reveals((m.left + m.right) / 2, 1439, &full, monitor, 1.0, None));
        // where the full glass would be, but far from the pill: the pointer passing over the screen's lower part is not aimed at it
        assert!(!reveals(i.middle.left + 5, i.middle.top + 5, &full, monitor, 1.0, None));
        assert!(!reveals((m.left + m.right) / 2, m.top - 40, &full, monitor, 1.0, None));
        // the side islands' pills too
        let l = pill(i.left);
        assert!(reveals(l.left + 2, l.top + 2, &full, monitor, 1.0, None));
        // the reach follows the unit
        assert!(!reveals((m.left + m.right) / 2, m.top - 20, &full, monitor, 1.0, None));
        assert!(reveals((m.left + m.right) / 2, m.top - 20, &full, monitor, 1.5, None));
        // nothing to aim at: nothing grows
        assert!(!reveals(10, 1439, &[], monitor, 1.0, None));
    }

    /// A maximised window ends at the top of the small band the dock reserves: its lowest rows are not the dock's, and a pointer on
    /// them leaves the dock small; the band itself and the pills still bring it, and the reach to the sides stays.
    #[test]
    fn a_maximised_window_over_the_band_does_not_grow_the_dock() {
        for unit in [1.0f32, 1.25, 1.5, 2.0] {
            let monitor = Rect::new(0, 0, 2560, 1440);
            let i = layout::islands(monitor, unit, W);
            let full = [i.left, i.middle, i.right];
            let band_top = monitor.bottom - reserved_thickness(unit);
            let m = pill(i.middle);
            let x = (m.left + m.right) / 2;
            // the window's last rows, just above the band (a status bar): small dock stays small
            for y in [band_top - 1, band_top - 5, band_top - px(NEAR, unit) + 1] {
                assert!(!reveals(x, y, &full, monitor, unit, Some(band_top)), "unit {unit}: row {y} of the window, band from {band_top}");
                assert!(reveals(x, y, &full, monitor, unit, None) || y < m.top - px(NEAR, unit), "without a band the reach is the old one");
            }
            // in the band, on the pill, beside it and under it: it grows
            assert!(reveals(x, band_top, &full, monitor, unit, Some(band_top)));
            assert!(reveals(x, m.top + 1, &full, monitor, unit, Some(band_top)));
            assert!(reveals(m.right + px(NEAR, unit) - 1, m.bottom - 1, &full, monitor, unit, Some(band_top)));
            assert!(reveals(x, monitor.bottom - 1, &full, monitor, unit, Some(band_top)));
            // a band edge below a pill's top (a band that is not the small one) never takes the pill itself away
            assert!(reveals(x, m.top, &full, monitor, unit, Some(monitor.bottom - 2)));
        }
    }

    #[test]
    fn the_contents_take_the_pointer_only_at_the_full_dock() {
        assert!(contents_take_pointer(1.0));
        for grow in [0.0f32, 0.25, 0.5, 0.9, 0.999] {
            assert!(!contents_take_pointer(grow), "{grow}");
        }
        // the contents are invisible for the whole of the lower half and not yet whole above it: never a press on something unseen
        assert!(content_opacity(0.999) < 1.0);
    }
}
