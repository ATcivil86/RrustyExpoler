//! Settings' card for the programs whose notifications the dock knows: one row each, with a choice of what the dock does with them
//! (the dock's pop-up and the bell / the bell only / nothing at all / Windows' own pop-up). The choice is the program's rule in
//! `notif_rules` (`settings::update` writes it; `banner_life::sync` then silences or restores that program's banner in the registry).
//!
//! The programs are the union of the saved rules and the programs Windows has a notification setting for
//! (`rf_win::toasts::banners::list_aumids`, a registry key listing). They are read once in the background and again every
//! [`REFRESH`] while the page is built (never on every frame), together with the names of the installed programs (one look at the
//! Start apps, the first time only). The rows are made by [`build_rows`], plain data that is tested without a window.
//!
//! A card of its own and not an entry of the Dock page for the reason `status_card.rs` gives: an entry is one control on one field,
//! and this is a list. Settings → Notifications puts it after the pop-ups' own settings.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::toasts::{self, Access, banners};

use super::cc_model::Words;
use super::{notif_model, notif_popup_view};
use crate::select_box::{Choice, select_box};
use crate::settings::{self, NotifRule, Settings, rule_for};
use crate::settings_view::{button, card_body, shell};
use crate::t;
use crate::theme::Palette;

/// How long a reading of the registry is used before the next page build reads it again.
const REFRESH: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------- the rows (plain data)

/// One program of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    pub aumid: String,
    pub name: String,
    /// What is shown in the choice: the saved rule, or what `rule_for` says without one.
    pub rule: NotifRule,
}

/// The four rules, in the order of the choice.
pub const RULES: [NotifRule; 4] = [NotifRule::Show, NotifRule::Bell, NotifRule::Ignore, NotifRule::Windows];

pub fn rule_label(rule: NotifRule) -> &'static str {
    match rule {
        NotifRule::Show => t!("Pop-up göster"),
        NotifRule::Bell => t!("Yalnızca zil"),
        NotifRule::Ignore => t!("Yoksay"),
        NotifRule::Windows => t!("Windows pop-up'ı"),
    }
}

/// A name for a program Windows has no friendly name for here: the AUMID without the part after `!`, the publisher id of a
/// package family (`_8wekyb3d8bbwe`), the namespace before the last dot, and the folder and `.exe` of a path.
pub fn short_name(aumid: &str) -> String {
    let id = aumid.split('!').next().unwrap_or(aumid);
    let id = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let id = id.strip_suffix(".exe").or_else(|| id.strip_suffix(".EXE")).unwrap_or(id);
    let id = id.split('_').next().unwrap_or(id);
    let id = id.rsplit('.').find(|s| !s.is_empty()).unwrap_or(id);
    if id.is_empty() { aumid.to_string() } else { id.to_string() }
}

/// The rows: the saved rules' programs and the programs seen in the registry, each once (AUMIDs compare without regard to case; the
/// saved rule's spelling wins), by name (without regard to case; the AUMID breaks a tie), each with the rule that applies to it.
/// `names` has the friendly names by lower-case AUMID. Windows' own system senders the registry lists ([`is_system`]) are left out
/// unless the user saved a rule for one.
pub fn build_rows(rules: &BTreeMap<String, NotifRule>, seen: &[String], names: &HashMap<String, String>) -> Vec<AppRow> {
    let mut all: Vec<String> = Vec::new();
    for a in rules.keys().chain(seen.iter().filter(|a| !is_system(a))) {
        if !a.trim().is_empty() && !all.iter().any(|x| x.eq_ignore_ascii_case(a)) {
            all.push(a.clone());
        }
    }
    let mut rows: Vec<AppRow> = all
        .into_iter()
        .map(|aumid| {
            let name = names.get(&aumid.to_lowercase()).filter(|n| !n.trim().is_empty()).cloned().unwrap_or_else(|| short_name(&aumid));
            let rule = rule_for(rules, &aumid);
            AppRow { aumid, name, rule }
        })
        .collect();
    rows.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.aumid.to_lowercase().cmp(&b.aumid.to_lowercase())));
    rows
}

/// Windows' own senders of system notices (`Windows.SystemToast.*`: autoplay, startup apps, Bluetooth...): not programs a person
/// thinks of, so not listed in the card.
pub fn is_system(aumid: &str) -> bool {
    aumid.get(..20).is_some_and(|p| p.eq_ignore_ascii_case("Windows.SystemToast."))
}

// ---------------------------------------------------------------- what the registry and the Start apps said

#[derive(Default)]
struct Seen {
    aumids: Vec<String>,
    /// Friendly names by lower-case AUMID; `None` until the Start apps were looked at once.
    names: Option<HashMap<String, String>>,
    at: Option<Instant>,
    /// The permission to read notifications as Windows said it at the last reading (this page runs in the main process, not the dock's,
    /// so the dock's state is not at hand); `None` before the first reading.
    access: Option<Access>,
}

static SEEN: Mutex<Seen> = Mutex::new(Seen { aumids: Vec::new(), names: None, at: None, access: None });
static LOADING: AtomicBool = AtomicBool::new(false);

fn lock() -> std::sync::MutexGuard<'static, Seen> {
    SEEN.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether a reading made at `at` is still good at `now`.
pub fn fresh(at: Option<Instant>, now: Instant) -> bool {
    at.is_some_and(|t| now.saturating_duration_since(t) < REFRESH)
}

/// The Dock page was built: reads the registry (and, the first time, the Start apps' names) in the background when the last reading is
/// old, and redraws when it found something new. Called from the page's build, so it costs a lock and a flag.
pub fn poll(cx: &mut App) {
    if fresh(lock().at, Instant::now()) || LOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    cx.spawn(async move |cx| {
        let need_names = lock().names.is_none();
        let (aumids, names, access) = cx
            .background_executor()
            .spawn(async move {
                let aumids = banners::list_aumids();
                // (the shell's list of apps must be asked on an STA thread, and may take a moment: only once)
                let names = need_names.then(|| {
                    rf_win::sta::call(Duration::from_secs(10), rf_win::apps::list)
                        .and_then(Result::ok)
                        .map(|apps| apps.into_iter().map(|a| (a.id.to_lowercase(), a.name)).collect::<HashMap<_, _>>())
                        .unwrap_or_default()
                });
                // (read here and not in `card`: it makes a WinRT call; `GetAccessStatus` never asks the user)
                (aumids, names, toasts::listener::access_now())
            })
            .await;
        let changed = {
            let mut g = lock();
            let changed = g.aumids != aumids || names.is_some() || g.access != Some(access);
            g.aumids = aumids;
            g.access = Some(access);
            if names.is_some() {
                g.names = names;
            }
            g.at = Some(Instant::now());
            changed
        };
        LOADING.store(false, Ordering::SeqCst);
        if changed {
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

// ---------------------------------------------------------------- the card

fn desc() -> &'static str {
    t!("Her uygulamanın bildirimlerine ne olacağını seçin: RenanDock'ın pop-up'ı ve zil, yalnızca zil, hiçbiri ya da Windows'un kendi pop-up'ı. Liste, Windows'un bildirim ayarı olan ve bildirim göndermiş uygulamaları gösterir.")
}

pub(crate) fn card(p: &Palette, s: &Settings, live: bool) -> Div {
    let (seen, names) = {
        let g = lock();
        (g.aumids.clone(), g.names.clone().unwrap_or_default())
    };
    let rows = build_rows(&s.notif_rules, &seen, &names);
    let secondary = p.text_secondary;
    let list: Vec<AnyElement> = rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let label = rule_label(r.rule);
            let control = if live {
                let aumid = r.aumid.clone();
                let current = r.rule;
                select_box(SharedString::from(format!("dock-notif-app-{i}")), p, label, move |_| {
                    RULES
                        .iter()
                        .map(|&rule| {
                            let aumid = aumid.clone();
                            Choice::new(rule_label(rule), rule == current, move |_, cx| {
                                let aumid = aumid.clone();
                                settings::update(cx, move |s| notif_popup_view::with_rule(&mut s.notif_rules, &aumid, rule));
                            })
                        })
                        .collect()
                })
            } else {
                div().h(px(32.)).px_3().flex().items_center().rounded(crate::theme::RADIUS_SM).border_1().border_color(p.border).text_sm().child(label).into_any_element()
            };
            h_flex()
                .gap_4()
                .items_center()
                .child(div().flex_1().min_w_0().text_sm().overflow_hidden().text_ellipsis().whitespace_nowrap().child(r.name))
                .child(control)
                .into_any_element()
        })
        .collect();
    let empty = list.is_empty();
    let inner = v_flex()
        .child(card_body(p, L::AppWindow, t!("Uygulamalar").into(), Some(desc().into()), None))
        .children(access_line(p, live))
        .child(
            v_flex()
                .pl(px(50.))
                .pr_4()
                .pb_3()
                .gap_2()
                .when(empty, |d| d.child(div().text_xs().text_color(secondary).child(t!("Henüz bildirim ayarı olan uygulama yok."))))
                .children(list),
        );
    shell(p).child(if live { inner } else { inner.opacity(0.55) })
}

/// What the dock last saw of the permission to read notifications: when it is not granted, one line and the button to Windows' page
/// (the bell's panel says the same, `notif_model::access_line`).
fn access_line(p: &Palette, live: bool) -> Option<AnyElement> {
    let a = lock().access.filter(|a| *a != Access::Granted)?;
    let line = notif_model::access_line(a, Words::current());
    Some(
        h_flex()
            .pl(px(50.))
            .pr_4()
            .pb_3()
            .gap_3()
            .items_center()
            .flex_wrap()
            .child(div().flex_1().min_w_0().text_xs().text_color(p.danger).child(line))
            .when(live, |d| d.child(button("dock-notif-privacy", p, t!("Bildirim ayarlarını aç"), |_, _| super::panel_parts::open_uri(toasts::PRIVACY_PAGE))))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    // Named, so it wins over the glob: `gpui_kit::*` (through `super::*`) brings GPUI's own `test` attribute, which would take the
    // place of the built-in one (see the note in `cal_view.rs`).
    use std::prelude::v1::test;

    fn rules(v: &[(&str, NotifRule)]) -> BTreeMap<String, NotifRule> {
        v.iter().map(|(k, r)| (k.to_string(), *r)).collect()
    }

    #[test]
    fn short_names_drop_the_package_noise() {
        assert_eq!(short_name("Microsoft.WindowsAlarms_8wekyb3d8bbwe!App"), "WindowsAlarms");
        assert_eq!(short_name("MSTeams_8wekyb3d8bbwe!MSTeams"), "MSTeams");
        assert_eq!(short_name("C:\\Program Files\\Foo\\foo.exe"), "foo");
        assert_eq!(short_name("Chrome"), "Chrome");
        assert_eq!(short_name("!!"), "!!");
    }

    #[test]
    fn the_rows_are_the_union_once_each_by_name() {
        let saved = rules(&[("Zed.App!App", NotifRule::Ignore), ("Beta.App!App", NotifRule::Bell)]);
        let seen: Vec<String> = ["zed.app!app", "Alpha.App!App", "Beta.App!App", "", "  "].map(String::from).to_vec();
        let mut names = HashMap::new();
        names.insert("alpha.app!app".to_string(), "Zulu".to_string());
        let rows = build_rows(&saved, &seen, &names);
        let got: Vec<(&str, &str)> = rows.iter().map(|r| (r.aumid.as_str(), r.name.as_str())).collect();
        // Beta and Zed named by their AUMIDs ("App" for all three...): the tie breaks by AUMID; Alpha has the friendly name Zulu
        assert_eq!(got, [("Beta.App!App", "App"), ("Zed.App!App", "App"), ("Alpha.App!App", "Zulu")]);
    }

    #[test]
    fn windows_system_senders_are_left_out_unless_they_have_a_rule() {
        let seen: Vec<String> = ["Windows.SystemToast.AutoPlay", "windows.systemtoast.StartupApp", "Contoso.App!App"].map(String::from).to_vec();
        let rows = build_rows(&BTreeMap::new(), &seen, &HashMap::new());
        assert_eq!(rows.iter().map(|r| r.aumid.as_str()).collect::<Vec<_>>(), ["Contoso.App!App"]);
        let saved = rules(&[("Windows.SystemToast.AutoPlay", NotifRule::Bell)]);
        assert_eq!(build_rows(&saved, &seen, &HashMap::new()).len(), 2, "a saved rule keeps it listed");
        assert!(!is_system("Windows.System"));
    }

    #[test]
    fn rows_sort_by_name_without_regard_to_case() {
        let mut names = HashMap::new();
        names.insert("a!x".to_string(), "banana".to_string());
        names.insert("b!x".to_string(), "Apple".to_string());
        names.insert("c!x".to_string(), "cherry".to_string());
        let seen: Vec<String> = ["A!x", "B!x", "C!x"].map(String::from).to_vec();
        let order: Vec<String> = build_rows(&BTreeMap::new(), &seen, &names).into_iter().map(|r| r.name).collect();
        assert_eq!(order, ["Apple", "banana", "cherry"]);
    }

    #[test]
    fn the_shown_rule_is_the_saved_one_or_the_default() {
        let saved = rules(&[("Mine!A", NotifRule::Ignore)]);
        let seen: Vec<String> = ["MSTeams_8wekyb3d8bbwe!MSTeams", "Plain!A", "mine!a"].map(String::from).to_vec();
        let rows = build_rows(&saved, &seen, &HashMap::new());
        let rule = |aumid: &str| rows.iter().find(|r| r.aumid == aumid).map(|r| r.rule);
        assert_eq!(rule("MSTeams_8wekyb3d8bbwe!MSTeams"), Some(NotifRule::Windows), "a default exception");
        assert_eq!(rule("Plain!A"), Some(NotifRule::Show), "no rule means Show");
        assert_eq!(rule("Mine!A"), Some(NotifRule::Ignore), "the saved one, whatever the letter case");
        assert_eq!(rows.len(), 3, "mine!a is the same program as Mine!A");
    }

    #[test]
    fn a_saved_program_not_in_the_registry_is_listed_and_nothing_gives_nothing() {
        let rows = build_rows(&rules(&[("Gone!A", NotifRule::Bell)]), &[], &HashMap::new());
        assert_eq!(rows, [AppRow { aumid: "Gone!A".into(), name: "Gone".into(), rule: NotifRule::Bell }]);
        assert!(build_rows(&BTreeMap::new(), &[], &HashMap::new()).is_empty());
    }

    #[test]
    fn a_reading_is_good_for_a_while() {
        let now = Instant::now();
        assert!(!fresh(None, now));
        assert!(fresh(Some(now), now));
        assert!(!fresh(Some(now), now + REFRESH));
    }

    #[test]
    fn every_rule_has_a_label_and_the_choice_lists_each_once() {
        let mut labels: Vec<&str> = RULES.iter().map(|r| rule_label(*r)).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), 4);
    }
}
