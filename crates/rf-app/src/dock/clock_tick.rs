use std::sync::Arc;
use std::time::Duration;

use futures::{StreamExt, channel::mpsc, future::{Either, select}};
use gpui_kit::*;
use rf_win::desktop::regnotify;
use rf_win::dock::{calendar, clock};

struct ClockChanges(mpsc::UnboundedSender<()>);
impl Global for ClockChanges {}

pub(super) fn changed(cx: &App) {
    if let Some(clock) = cx.try_global::<ClockChanges>() {
        let _ = clock.0.unbounded_send(());
    }
}

pub(super) fn start(cx: &mut App) {
    let (tx, mut changes) = mpsc::unbounded();
    let settings_tx = tx.clone();
    let watch = regnotify::watch_keys_with(
        &[r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", r"Control Panel\International"],
        false,
        Arc::new(move |_| {
            let _ = settings_tx.unbounded_send(());
        }),
    );
    cx.set_global(ClockChanges(tx));
    cx.spawn(async move |cx| {
        let _watch = watch;
        let mut formats = clock::ClockFormats::default();
        let mut format_minute = None;
        loop {
            let now = clock::local_time();
            if format_minute != Some(now.minute) {
                formats = clock::dock_formats(cx.update(|cx| super::right::clock_seconds_on(cx)));
                format_minute = Some(now.minute);
            }
            let lines = clock::lines(&now, &formats);
            cx.update(|cx| {
                for island in super::host::right_islands(cx) {
                    island.update(cx, |right, cx| right.set_clock(&lines, cx));
                }
            });
            let delay = clock::ms_until_next_tick(&now, calendar::has_seconds(&formats.time));
            let tick = cx.background_executor().timer(Duration::from_millis(u64::from(delay) + 10));
            if let Either::Left((change, _)) = select(changes.next(), tick).await {
                if change.is_none() {
                    break;
                }
                while changes.try_recv().is_ok() {}
                format_minute = None;
            }
        }
    })
    .detach();
}
