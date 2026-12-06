use super::super::{feedback, host, left, look, panel, plan, start_button};
use super::{DOT_DROP, LABEL_H, MiddleIsland, PRESS_DIM, PRESS_DIP};
use crate::settings::Settings;
use crate::t;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::dock::layout::{ICON_REST, Rect};

const FEEDBACK_KEY: &str = "\0dock-start";

pub(super) struct StartCell {
    x: f32,
    width: f32,
    up: f32,
    dx: f32,
    grow: f32,
    opacity: f32,
    glyph_frames: [start_button::Frame; start_button::DIAGONALS],
}

impl StartCell {
    pub(super) fn new(slot: (f32, f32), unit: f32, baseline_y: f32, pose: feedback::Pose, glyph: &start_button::StartButton, now: u64) -> Self {
        let pressed = glyph.is_pressed();
        let (x, width) = plan::whole_pixels(slot.0, slot.1, unit);
        Self {
            x, width, up: pose.up.min((baseline_y - width).max(0.0)), dx: pose.dx,
            grow: pose.grow - if pressed { PRESS_DIP } else { 0.0 },
            opacity: if pressed { PRESS_DIM } else { 1.0 },
            glyph_frames: glyph.frames(now),
        }
    }

    pub(super) fn bounds(&self, baseline_y: f32) -> [f32; 4] {
        feedback::posed_box(self.x, self.width, baseline_y, self.up, self.dx, self.grow)
    }

    pub(super) fn element(&self, mon: host::MonId, k: f32, scale: f32, bottom: f32, labels: bool, pal: look::Palette, cx: &mut Context<MiddleIsland>) -> AnyElement {
        let u = |value: f32| px(value * k);
        let extra = self.grow * self.width;
        let picture_side = self.width + 2.0 * extra;
        let active = panel::is_start_open_on(mon, cx);
        let vertical = host::vertical(cx);
        div()
            .id("dock-joined-start")
            .absolute()
            .when(!vertical, |d| d.left(u(self.x)).bottom(u(bottom)))
            .when(vertical, |d| d.top(u(self.x)).right(u(bottom)))
            .size(u(self.width)).cursor_pointer()
            .child(div().absolute()
                .when(!vertical, |d| d.left(u(self.dx - extra)).top(u(-self.up - extra)))
                .when(vertical, |d| d.top(u(self.dx - extra)).left(u(-self.up - extra)))
                .size(u(picture_side)).flex().items_center().justify_center().opacity(self.opacity)
                .child(start_button::logo(self.glyph_frames, picture_side * k / plan::LOGO, scale, pal.mix)))
            .when(labels, |cell| {
                let label_width = ICON_REST + 2.0;
                cell.child(div().absolute().top(u(self.width + 1.0)).left(u((self.width - label_width) / 2.0))
                    .w(u(label_width)).h(u(LABEL_H)).flex().justify_center().text_size(u(10.0)).line_height(u(LABEL_H))
                    .overflow_hidden().child(t!("Başlat")))
            })
            .when(active, |cell| {
                let (width, height) = look::running_dot_size(true);
                let at = u((self.width - width) / 2.0);
                let outward = u(-DOT_DROP - if labels { LABEL_H } else { 0.0 });
                cell.child(div().absolute()
                    .when(!vertical, |d| d.left(at).bottom(outward).w(u(width)).h(u(height)))
                    .when(vertical, |d| d.top(at).right(outward).h(u(width)).w(u(height))).rounded_full().bg(pal.running_dot(true).hsla()))
            })
            .on_hover(cx.listener(|me, hovered: &bool, _, cx| {
                if *hovered != me.start_glyph.is_hovered() {
                    let now = me.now_ms();
                    if *hovered {
                        me.start_glyph.enter(now, crate::settings::animations());
                    } else {
                        me.start_glyph.leave(now, crate::settings::animations());
                    }
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|me, _, _, cx| {
                me.press_at = None;
                me.swallow_click = false;
                me.start_glyph.press(me.now_ms(), crate::settings::animations());
                cx.notify();
            }))
            .on_click(cx.listener(move |me, _, _, cx| {
                if me.drag.is_some() || std::mem::take(&mut me.swallow_click) {
                    return;
                }
                if !cx.global::<Settings>().dock_own_start {
                    me.start_feedback(true, cx);
                }
                cx.defer(move |cx| left::press_start(mon, cx));
            }))
            .on_mouse_up(MouseButton::Right, cx.listener(move |me, ev: &MouseUpEvent, _, cx| {
                if ev.modifiers.shift { return; }
                cx.stop_propagation();
                if !me.right.row_up() && me.drag.is_none() {
                    cx.defer(move |cx| left::start_context_menu(mon, cx));
                }
            }))
            .into_any_element()
    }
}

pub(super) fn screen_bounds(local: [f32; 4], rest_glass: Rect, left_inset: f32, bottom_y: f32, unit: f32) -> Rect {
    let x = |local_x: f32| rest_glass.left + ((local_x - left_inset) * unit).round() as i32;
    let y = |local_y: f32| rest_glass.bottom + ((local_y - bottom_y) * unit).round() as i32;
    Rect::new(x(local[0]), y(local[1]), x(local[0] + local[2]), y(local[1] + local[3]))
}

impl MiddleIsland {
    pub(in super::super) fn start_panel_changed(&mut self, open: bool, cx: &mut Context<Self>) {
        self.start_glyph.panel_changed(open, self.now_ms(), crate::settings::animations());
        self.start_feedback(open, cx);
    }

    fn start_feedback(&mut self, open: bool, cx: &mut Context<Self>) {
        let answer = if open { feedback::Answer::Raise } else { feedback::Answer::Minimize };
        self.feedback.click(FEEDBACK_KEY, answer, self.now_ms(), crate::settings::animations());
        cx.notify();
    }

    pub(super) fn release_start_glyph(&mut self, inside: bool) -> bool {
        let was_pressed = self.start_glyph.is_pressed();
        self.start_glyph.release(self.now_ms(), inside, crate::settings::animations());
        was_pressed
    }

    pub(super) fn start_cell(&self, slot: (f32, f32), unit: f32, baseline_y: f32, now: u64) -> StartCell {
        StartCell::new(slot, unit, baseline_y, self.feedback.pose(FEEDBACK_KEY, now), &self.start_glyph, now)
    }
}

#[cfg(test)]
mod tests {
    use super::{screen_bounds, Rect};

    #[test]
    fn the_anchor_uses_the_displayed_icon_and_the_monitor_dpi() {
        for (left, bottom, scale) in [(1234, 1988, 2.0), (-1200, 1520, 1.25)] {
            let glass = Rect::from_xywh(left, bottom - 90, 512, 90);
            let anchor = screen_bounds([44.0, 72.0, 48.0, 48.0], glass, 36.0, 132.0, scale);
            assert_eq!(anchor.left, left + (8.0 * scale).round() as i32);
            assert_eq!(anchor.bottom, bottom - (12.0 * scale).round() as i32);
            assert_eq!(anchor.width(), (48.0 * scale).round() as i32);
            assert_eq!(anchor.height(), anchor.width());
        }
    }
}
