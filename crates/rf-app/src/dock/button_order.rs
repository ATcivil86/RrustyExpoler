use std::collections::{HashMap, HashSet};
use rf_win::tasklist::Task;
use rf_win::apps::TaskbarApp;
use rf_win::dock::{DockApp, DockItem, IconSource, Launch};

pub(super) fn key(app: &DockApp) -> String {
    app.launch.as_ref().map(Launch::button_key).unwrap_or_else(|| app.key.to_lowercase())
}

pub(super) fn keys(items: &[DockItem]) -> Vec<String> {
    items.iter().filter_map(|item| match item {
        DockItem::App(app) => Some(key(app)),
        _ => None,
    }).collect()
}

fn native_rank(app: &DockApp, explorer: &[TaskbarApp]) -> Option<usize> {
    if let Some(rank) = explorer.iter().position(|button| button.id.eq_ignore_ascii_case(&app.key)) { return Some(rank) }
    match &app.launch {
        Some(Launch::Packaged(id)) => explorer.iter().position(|button| button.id.eq_ignore_ascii_case(id)),
        Some(Launch::Exe { path, .. }) => {
            let mut matches = explorer.iter().enumerate().filter(|(_, button)|
                button.target.as_ref().is_some_and(|exe| exe.as_os_str().eq_ignore_ascii_case(path.as_os_str())));
            let (rank, _) = matches.next()?;
            matches.next().is_none().then_some(rank)
        }
        _ => None,
    }
}

fn rank_key(app: &DockApp) -> (String, String) {
    (app.key.to_lowercase(), key(app))
}

fn taskbar_ranks(buttons: &[DockItem], explorer: &[TaskbarApp]) -> HashMap<(String, String), usize> {
    let apps = buttons.iter().filter_map(|button| if let DockItem::App(app) = button { Some(app) } else { None });
    let mut ranks = HashMap::new();
    let mut unresolved = Vec::new();
    for app in apps.clone() {
        if let Some(rank) = native_rank(app, explorer) {
            ranks.insert(rank_key(app), rank);
        } else if !app.windows.is_empty() && !app.name.is_empty() {
            unresolved.push(app);
        }
    }
    if unresolved.is_empty() { return ranks }
    let mut names = HashMap::new();
    for app in apps {
        *names.entry(app.name.to_lowercase()).or_insert(0usize) += 1;
    }
    let claimed: std::collections::HashSet<_> = ranks.values().copied().collect();
    for app in unresolved {
        let name = app.name.to_lowercase();
        if names[&name] != 1 { continue }
        let mut matches = explorer.iter().enumerate().filter(|(rank, entry)| !claimed.contains(rank) && entry.name == name);
        if let Some((rank, _)) = matches.next() && matches.next().is_none() {
            ranks.insert(rank_key(app), rank);
        }
    }
    ranks
}

pub(super) fn registered_icons(items: &mut [DockItem], explorer: &[TaskbarApp], groups: &[(String, Vec<Task>)], has_icon: impl Fn(&std::path::Path) -> bool) {
    let explicit: HashSet<&str> = groups.iter().filter(|(_, tasks)| tasks.first().is_some_and(|task| task.relaunch.is_some())).map(|(key, _)| key.as_str()).collect();
    for item in items {
        let DockItem::App(app) = item else { continue };
        if app.pinned { continue }
        let Some(entry) = explorer.iter().find(|button| button.id.eq_ignore_ascii_case(&app.key)) else { continue };
        let Some(registered) = &entry.target else { continue };
        let direct = matches!(&app.icon, IconSource::File(path) if path.as_os_str().eq_ignore_ascii_case(registered.as_os_str()));
        if !direct && has_icon(registered) {
            app.icon = IconSource::File(registered.clone());
        }
        if app.launch.is_none() || (!explicit.contains(app.key.as_str()) && matches!(&app.launch, Some(Launch::Exe { args, .. }) if args.is_empty())) {
            app.launch = Some(Launch::Exe { path: registered.clone(), args: String::new() });
        }
    }
}

pub(super) fn remember(previous: &[String], visible: &[String]) -> Vec<String> {
    let mut combined = previous.to_vec();
    for key in visible {
        if !combined.contains(key) {
            combined.push(key.clone());
        }
    }
    super::reorder::fill_slots(&combined, visible)
}

pub(super) fn arrange(items: &mut [DockItem], explorer: &[TaskbarApp], saved: &[String], anchors: &[String], session: &[String]) {
    let count = items.iter().take_while(|item| matches!(item, DockItem::App(_))).count();
    let apps = &mut items[..count];
    if apps.len() < 2 { return }
    let ranks = taskbar_ranks(apps, explorer);
    apps.sort_by_cached_key(|item| {
        let DockItem::App(app) = item else { unreachable!() };
        match ranks.get(&rank_key(app)).copied() {
            Some(rank) => (1, rank),
            None if app.pinned => (0, 0),
            None => (2, 0),
        }
    });
    if !saved.is_empty() && !anchors.is_empty() {
        let mut base = HashMap::new();
        let mut base_index = 0;
        for item in apps.iter() {
            let DockItem::App(app) = item else { unreachable!() };
            let id = key(app);
            if !(app.pinned && anchors.contains(&id) && saved.contains(&id)) {
                base.entry(id).or_insert(base_index);
                base_index += 1;
            }
        }
        apps.sort_by_cached_key(|item| {
            let DockItem::App(app) = item else { unreachable!() };
            let id = key(app);
            if let Some(&index) = base.get(&id) { return (index, 1, 0) }
            let slot = saved.iter().position(|candidate| candidate == &id).unwrap_or(saved.len());
            let preceding = saved[..slot].iter().rev().find_map(|other| base.get(other).map(|index| index+1));
            let following = saved.get(slot + 1..).and_then(|tail| tail.iter().find_map(|other| base.get(other).copied()));
            (preceding.or(following).unwrap_or(slot).min(base_index), 0, slot)
        });
    }
    if !session.is_empty() {
        apps.sort_by_cached_key(|item| {
            let DockItem::App(app) = item else { unreachable!() };
            let id = key(app);
            session.iter().position(|saved| saved == &id).unwrap_or(usize::MAX)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_win::dock::Place;

    fn native(ids: &[&str]) -> Vec<TaskbarApp> {
        ids.iter().map(|id| TaskbarApp { id: id.to_string(), ..Default::default() }).collect()
    }

    fn app(id: &str, pinned: bool, open: bool) -> DockItem {
        DockItem::App(DockApp { key: id.into(), name: id.into(), pinned, launch: Some(Launch::Packaged(id.into())),
            icon: IconSource::Packaged(id.into()), windows: if open {vec![1]} else {Vec::new()}, active: false })
    }

    #[test]
    fn explorer_order_wins_over_z_order_and_places_stay_at_the_end() {
        let mut buttons = vec![app("last",false,true), app("first",false,true), DockItem::Separator, DockItem::Place(Place::Downloads)];
        arrange(&mut buttons,&native(&["first","last"]),&[],&[],&[]);
        assert_eq!(keys(&buttons), ["first","last"]);
        assert!(matches!(buttons.last(),Some(DockItem::Place(Place::Downloads))));
    }

    #[test]
    fn a_local_pin_keeps_its_slot_across_close_reopen_and_restart() {
        let saved = vec!["a".into(),"p".into(),"b".into()];
        for open in [false,true] {
            let mut buttons = vec![app("p",true,open),app("b",false,true),app("a",false,true)];
            let stock = if open { native(&["a","b","p"]) } else { native(&["a","b"]) };
            arrange(&mut buttons,&stock,&saved,&["p".into()],&[]);
            assert_eq!(keys(&buttons), ["a","p","b"]);
        }
    }

    #[test]
    fn adjacent_pins_keep_their_slots_when_the_second_window_reopens() {
        let mut buttons = vec![app("p",true,true), app("q",true,true),app("a",false,true)];
        let saved = ["p","q","a"].map(str::to_owned);
        arrange(&mut buttons, &native(&["p","a","q"]), &saved, &["p".into(),"q".into()], &[]);
        assert_eq!(keys(&buttons), ["p","q","a"]);
    }

    #[test]
    fn an_untouched_native_pin_follows_reordering_in_explorer() {
        let mut buttons = vec![app("a",true,false),app("b",true,false)];
        arrange(&mut buttons,&native(&["b","a"]),&["a".into(),"b".into()],&[],&[]);
        assert_eq!(keys(&buttons), ["b","a"]);
    }

    #[test]
    fn copying_a_taskbar_shortcut_does_not_change_its_button_identity() {
        let original = Launch::Link(r"C:\Test\TaskBar\Work.lnk".into());
        let copy = Launch::Link(r"C:\Test\dock-pins\Work.lnk".into());
        assert_eq!(original.button_key(), copy.button_key());
    }

    #[test]
    fn a_running_helper_uses_the_registered_application_icon() {
        let mut app = app("dev.example.editor",false,true);
        if let DockItem::App(button) = &mut app {
            button.icon = IconSource::File("editor-admin.exe".into());
            button.launch = None;
        }
        let target = std::path::PathBuf::from("editor.exe");
        let registration = TaskbarApp { id: "dev.example.editor".into(), target: Some(target.clone()), ..Default::default() };
        registered_icons(std::slice::from_mut(&mut app), std::slice::from_ref(&registration), &[], |_| false);
        assert!(matches!(&app, DockItem::App(button) if button.icon == IconSource::File("editor-admin.exe".into())));
        assert!(matches!(&app, DockItem::App(button) if button.launch == Some(Launch::Exe { path: target.clone(), args: String::new() })));
        registered_icons(std::slice::from_mut(&mut app), &[registration], &[], |_| true);
        assert!(matches!(app, DockItem::App(button) if button.icon == IconSource::File(target)));
    }

    #[test]
    fn a_registered_icon_does_not_replace_an_explicit_relaunch_command() {
        use rf_win::tasklist::Relaunch;
        let key = "dev.example.editor";
        let target = std::path::PathBuf::from("editor.exe");
        let launcher = std::path::PathBuf::from("launcher.exe");
        let command = Launch::Exe { path: launcher.clone(), args: String::new() };
        let task = Task { hwnd: 1, title: "Editor".into(), pid: 1, exe: Some(target.clone()), app_id: Some(key.into()), minimized: false,
            relaunch: Some(Relaunch { program: launcher, args: String::new(), name: None, icon: None }) };
        let mut item = app(key, false, true);
        let DockItem::App(button) = &mut item else { unreachable!() };
        button.launch = Some(command.clone());
        let registry = TaskbarApp { id: key.into(), target: Some(target.clone()), ..Default::default() };
        registered_icons(std::slice::from_mut(&mut item), &[registry], &[(key.into(), vec![task])], |_| true);
        assert!(matches!(item, DockItem::App(button) if button.launch == Some(command) && button.icon == IconSource::File(target)));
    }

    #[test]
    fn a_portable_window_can_match_a_unique_caption_without_an_app_id() {
        let mut buttons = vec![app("known",false,true), app("Portable",false,true)];
        let mut stock = native(&["opaque.windows.id","known"]);
        stock[0].name = "portable".into();
        arrange(&mut buttons, &stock, &[], &[], &[]);
        assert_eq!(keys(&buttons), ["portable","known"]);
    }

    #[test]
    fn explicit_window_ids_distinguish_buttons_with_the_same_executable() {
        let mut buttons = vec![app("first.profile", false, true), app("second.profile", false, true)];
        for button in &mut buttons {
            if let DockItem::App(app) = button {
                app.launch = Some(Launch::Exe { path: "editor.exe".into(), args: String::new() });
            }
        }
        arrange(&mut buttons, &native(&["second.profile", "first.profile"]), &[], &[], &[]);
        assert!(matches!(&buttons[0], DockItem::App(app) if app.key == "second.profile"));
    }

    #[test]
    fn ambiguous_captions_do_not_claim_another_button() {
        let mut buttons = vec![app("one",false,true),app("two",false,true)];
        for button in &mut buttons {
            if let DockItem::App(app) = button { app.name = "Editor".into() }
        }
        let mut stock = native(&["first.id","second.id"]);
        for entry in &mut stock { entry.name = "editor".into() }
        assert!(taskbar_ranks(&buttons,&stock).is_empty());
        buttons.pop();
        assert!(taskbar_ranks(&buttons,&stock).is_empty());
    }

    #[test]
    fn updating_one_monitor_preserves_hidden_slots() {
        assert_eq!(remember(&["a".into(),"hidden".into(),"b".into()], &["b".into(),"new".into(),"a".into()]),
                   ["b","hidden","new","a"]);
    }
}
