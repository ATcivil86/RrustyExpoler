//! The profiles of a Chromium browser (Chrome, Edge, Brave, Vivaldi) for the app menu: a right click on the browser in the dock lists
//! its other profiles, and choosing one starts the browser with `--profile-directory="<dir>"`, exactly what the browser's own
//! per-profile shortcuts do.
//!
//! The browser keeps its profiles in `<User Data>\Local State` (JSON): `profile.info_cache` names each profile's folder and what it is
//! called, `profile.profiles_order` is the order of its own profile picker. The User Data folder is under `%LOCALAPPDATA%`, named by
//! where the program is installed (`Google\Chrome\Application\chrome.exe` is `Google\Chrome\User Data`), not by the program's file
//! name: Chrome, Chrome Beta and Chrome Canary are all `chrome.exe`.
//!
//! The parsing, the mapping and the quoting are pure and tested; [`for_menu`] reads the disk (and a pinned shortcut, through the shell)
//! and is called from a worker thread. The parsed file is kept until its modification time changes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use super::model::{IconSource, Launch};

/// One profile as the browser lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The profile's folder in User Data ("Default", "Profile 4"): what `--profile-directory` takes.
    pub dir: String,
    /// The name the browser's profile picker shows.
    pub name: String,
}

/// A profile the menu offers: its name, its picture and how to start the browser in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuProfile {
    pub name: String,
    pub icon: IconSource,
    /// The browser's program and `--profile-directory="<dir>"`.
    pub program: PathBuf,
    pub args: String,
}

/// The Chromium browsers whose profiles are listed: the program's file name and the folder it is installed in, which is also where its
/// User Data lives under `%LOCALAPPDATA%` (`<folder>\User Data`).
const BROWSERS: &[(&str, &str)] = &[
    ("chrome.exe", r"Google\Chrome"),
    ("chrome.exe", r"Google\Chrome Beta"),
    ("chrome.exe", r"Google\Chrome Dev"),
    ("chrome.exe", r"Google\Chrome SxS"),
    ("msedge.exe", r"Microsoft\Edge"),
    ("msedge.exe", r"Microsoft\Edge Beta"),
    ("msedge.exe", r"Microsoft\Edge Dev"),
    ("msedge.exe", r"Microsoft\Edge SxS"),
    ("brave.exe", r"BraveSoftware\Brave-Browser"),
    ("brave.exe", r"BraveSoftware\Brave-Browser-Beta"),
    ("brave.exe", r"BraveSoftware\Brave-Browser-Nightly"),
    ("vivaldi.exe", "Vivaldi"),
];

/// The picture a browser keeps in each profile's folder (the one its per-profile shortcuts and taskbar buttons wear). Chrome and Brave
/// write the first, Edge the second.
const ICON_FILES: &[&str] = &["Google Profile.ico", "Edge Profile.ico", "Brave Profile.ico"];

/// Profile folders that are never a person's profile, whatever the file says of them.
const NOT_PEOPLE: &[&str] = &["Guest Profile", "System Profile"];

/// The User Data folder of the browser `exe` is, under `local_app_data`; `None` for a program that is not one of [`BROWSERS`]. The
/// install folder decides, wherever it is (Program Files for a machine-wide install, `%LOCALAPPDATA%` for a per-user one): the path must
/// end in `\<folder>\Application\<file>`.
pub fn user_data_dir(exe: &Path, local_app_data: &Path) -> Option<PathBuf> {
    let path = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    let (dir, file) = path.rsplit_once('\\')?;
    let (_, install) = BROWSERS.iter().find(|(name, install)| file == *name && dir.ends_with(&format!("\\{}\\application", install.to_lowercase())))?;
    Some(local_app_data.join(install).join("User Data"))
}

/// The profiles a `Local State` file lists, in the order of the browser's profile picker (`profiles_order`; the ones it does not name
/// follow, by name). Profiles the browser keeps out of its picker (a guest, an ephemeral or an omitted one, the system profile) are
/// left out. Text that is not such a file gives none.
pub fn parse_local_state(text: &str) -> Vec<Profile> {
    read_state(text).unwrap_or_default()
}

/// [`parse_local_state`], with `None` for text that is not JSON at all (a file caught half written), which is not worth keeping.
fn read_state(text: &str) -> Option<Vec<Profile>> {
    let json = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let profile = &json["profile"];
    let Some(cache) = profile["info_cache"].as_object() else { return Some(Vec::new()) };
    let flag = |v: &serde_json::Value, k: &str| v[k].as_bool().unwrap_or(false);
    let word = |v: &serde_json::Value, k: &str| v[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let mut found: Vec<Profile> = cache
        .iter()
        .filter(|(dir, v)| {
            v.is_object()
                && !dir.trim().is_empty()
                && !NOT_PEOPLE.iter().any(|n| n.eq_ignore_ascii_case(dir))
                && !flag(v, "is_guest")
                && !flag(v, "is_ephemeral")
                && !flag(v, "is_omitted_from_profile_list")
        })
        .map(|(dir, v)| {
            // (a profile that kept the name it was given, "Person 1", is shown by its account's first name, as the picker does)
            let account = word(v, "gaia_given_name").or_else(|| word(v, "gaia_name"));
            let own = word(v, "name");
            let name = if flag(v, "is_using_default_name") { account.or(own) } else { own.or(account) };
            Profile { dir: dir.clone(), name: name.unwrap_or_else(|| dir.clone()) }
        })
        .collect();
    let order: Vec<&str> = profile["profiles_order"].as_array().map(|a| a.iter().filter_map(|d| d.as_str()).collect()).unwrap_or_default();
    let rank = |p: &Profile| order.iter().position(|d| *d == p.dir).unwrap_or(usize::MAX);
    found.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.dir.cmp(&b.dir)));
    Some(found)
}

/// Whether a button's arguments start the browser in its own default User Data: `--user-data-dir` points it at another store, whose
/// profiles are not the ones `%LOCALAPPDATA%` holds (and a profile of it cannot be started without that flag); `--app-id` is an
/// installed site, which is an app of its own and has no profiles to choose.
pub fn uses_default_store(args: &str) -> bool {
    !args.contains("--user-data-dir") && !args.contains("--app-id=")
}

/// The arguments that start the browser in the profile of folder `dir`: `--profile-directory="Profile 4"`. A folder name with a quote
/// or a control character in it (no folder can have one) gives `None` rather than a command line that means something else; a
/// backslash at the end is doubled, or the closing quote would be read as part of the name.
pub fn launch_args(dir: &str) -> Option<String> {
    if dir.trim().is_empty() || dir.contains(|c: char| c == '"' || c.is_control()) {
        return None;
    }
    let tail = if dir.ends_with('\\') { "\\" } else { "" };
    Some(format!("--profile-directory=\"{dir}{tail}\""))
}

/// The profile folder a command line names (`--profile-directory="Profile 4"`, or without quotes when there is no space in it).
pub fn profile_in_args(args: &str) -> Option<String> {
    const FLAG: &str = "--profile-directory=";
    let start = args.find(FLAG)? + FLAG.len();
    let rest = &args[start..];
    let dir = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => rest.split(char::is_whitespace).next().unwrap_or_default(),
    };
    let dir = dir.trim();
    (!dir.is_empty()).then(|| dir.to_string())
}

/// Whether a dock key (a window's AppUserModelID, lower case) is the profile of folder `dir`. The browser gives each profile's windows
/// the id of the browser followed by `.UserData.` and the folder's name without its spaces (`Chrome.UserData.Profile4`); the first
/// profile's windows have the browser's id alone, which is also a plain shortcut's, so that one is never told by its key.
pub fn key_is_profile(key: &str, dir: &str) -> bool {
    let wanted: String = dir.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').collect::<String>().to_lowercase();
    !wanted.is_empty() && key.to_lowercase().rsplit_once(".userdata.").is_some_and(|(_, id)| id == wanted)
}

/// The folder of the profile a dock button is: named by the arguments it is started with, else by its key; `None` when the button is
/// the browser itself (a plain shortcut, which opens the profile used last).
pub fn current_profile(key: &str, args: &str, profiles: &[Profile]) -> Option<String> {
    if let Some(dir) = profile_in_args(args) {
        return profiles.iter().find(|p| p.dir.eq_ignore_ascii_case(&dir)).map(|p| p.dir.clone()).or(Some(dir));
    }
    profiles.iter().find(|p| key_is_profile(key, &p.dir)).map(|p| p.dir.clone())
}

/// What the menu lists of `profiles`: nothing unless the browser has two or more, and never the profile the button already is (its own
/// name row starts that one; the list is where the OTHER profiles are).
pub fn others(profiles: &[Profile], current: Option<&str>) -> Vec<Profile> {
    if profiles.len() < 2 {
        return Vec::new();
    }
    profiles.iter().filter(|p| current.is_none_or(|c| !p.dir.eq_ignore_ascii_case(c))).cloned().collect()
}

/// The profiles the app menu offers for a dock button: `key` is the dock's key, `exe` the program as `model::jump_identity` gives it,
/// `launch` how the button starts its app (a shortcut is read for its program and its arguments). Empty for anything that is not a
/// Chromium browser with two or more profiles. Blocks (the disk, the shell for a shortcut): a worker thread only.
pub fn for_menu(key: &str, exe: Option<&Path>, launch: Option<&Launch>) -> Vec<MenuProfile> {
    let (mut program, mut args) = (exe.map(Path::to_path_buf), String::new());
    match launch {
        Some(Launch::Exe { path, args: a }) => {
            program = Some(path.clone());
            args = a.clone();
        }
        // (a profile's own shortcut, pinned: its icon is the profile's picture, so the program is only known from the shortcut)
        Some(Launch::Link(lnk)) => {
            crate::shell::ensure_com();
            if let Some(f) = super::pins::read_link(lnk).filter(|f| !f.target.as_os_str().is_empty()) {
                program = Some(f.target);
                args = f.args;
            }
        }
        _ => {}
    }
    let Some(program) = program else { return Vec::new() };
    if !uses_default_store(&args) {
        return Vec::new();
    }
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else { return Vec::new() };
    let Some(data) = user_data_dir(&program, &local) else { return Vec::new() };
    let profiles = cached(&data.join("Local State"));
    let current = current_profile(key, &args, &profiles);
    others(&profiles, current.as_deref())
        .into_iter()
        .filter_map(|p| {
            let args = launch_args(&p.dir)?;
            let icon = ICON_FILES
                .iter()
                .map(|f| data.join(&p.dir).join(f))
                .find(|f| f.is_file())
                .map_or_else(|| IconSource::File(program.clone()), |file| IconSource::Resource { file, index: 0 });
            Some(MenuProfile { name: p.name, icon, program: program.clone(), args })
        })
        .collect()
}

/// The parsed `Local State` files, by path, with the modification time they were read at.
static CACHE: Mutex<Option<Kept>> = Mutex::new(None);

type Kept = HashMap<PathBuf, (SystemTime, Vec<Profile>)>;

/// The profiles of a `Local State` file, read again only when it changed (the browser rewrites it now and then while it runs; the menu
/// asks at every right click).
fn cached(file: &Path) -> Vec<Profile> {
    let Some(modified) = std::fs::metadata(file).and_then(|m| m.modified()).ok() else { return Vec::new() };
    let Ok(mut c) = CACHE.lock() else { return Vec::new() };
    kept_or_read(c.get_or_insert_with(HashMap::new), file, modified, || std::fs::read_to_string(file).ok().and_then(|t| read_state(&t)))
}

/// [`cached`] over a given cache and reader (pure but for `read`). A read that failed (the file held open by a scanner, or caught half
/// written) gives nothing now and is not kept: kept, it would hide the profiles until the browser next rewrote the file.
fn kept_or_read(cache: &mut Kept, file: &Path, modified: SystemTime, read: impl FnOnce() -> Option<Vec<Profile>>) -> Vec<Profile> {
    if let Some((at, profiles)) = cache.get(file)
        && *at == modified
    {
        return profiles.clone();
    }
    let Some(profiles) = read() else { return Vec::new() };
    cache.insert(file.to_path_buf(), (modified, profiles.clone()));
    profiles
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(dir: &str, name: &str) -> Profile {
        Profile { dir: dir.into(), name: name.into() }
    }

    #[test]
    fn the_profiles_come_in_the_pickers_order_and_the_ones_it_does_not_name_follow_by_name() {
        let text = r#"{"profile": {
            "info_cache": {
                "Default": {"name": "Person 1"},
                "Profile 4": {"name": "Work"},
                "Profile 2": {"name": "home"},
                "Profile 7": {"name": "Archive"}
            },
            "profiles_order": ["Profile 4", "Default", "Profile 9"]
        }}"#;
        assert_eq!(parse_local_state(text), [p("Profile 4", "Work"), p("Default", "Person 1"), p("Profile 7", "Archive"), p("Profile 2", "home")]);
    }

    #[test]
    fn a_file_without_an_order_is_ordered_by_name() {
        let text = r#"{"profile": {"info_cache": {"Profile 1": {"name": "b"}, "Default": {"name": "A"}}}}"#;
        assert_eq!(parse_local_state(text), [p("Default", "A"), p("Profile 1", "b")]);
    }

    #[test]
    fn a_profile_that_kept_its_given_name_is_shown_by_its_accounts_name() {
        let text = r#"{"profile": {"info_cache": {
            "Default": {"name": "Person 1", "is_using_default_name": true, "gaia_given_name": "Ada"},
            "Profile 1": {"name": "Person 2", "is_using_default_name": true, "gaia_given_name": ""},
            "Profile 2": {"name": "Work", "is_using_default_name": false, "gaia_given_name": "Ada"},
            "Profile 3": {"gaia_name": "Ada Lovelace"},
            "Profile 4": {"name": "  "}
        }}}"#;
        let names: Vec<(String, String)> = parse_local_state(text).into_iter().map(|p| (p.dir, p.name)).collect();
        assert!(names.contains(&("Default".into(), "Ada".into())));
        assert!(names.contains(&("Profile 1".into(), "Person 2".into())), "no account: the given name stays");
        assert!(names.contains(&("Profile 2".into(), "Work".into())), "a name the user chose wins");
        assert!(names.contains(&("Profile 3".into(), "Ada Lovelace".into())), "no name of its own");
        assert!(names.contains(&("Profile 4".into(), "Profile 4".into())), "no name at all: the folder's");
    }

    #[test]
    fn guests_and_profiles_kept_out_of_the_picker_are_not_listed() {
        let text = r#"{"profile": {"info_cache": {
            "Default": {"name": "A"},
            "Guest Profile": {"name": "Guest"},
            "System Profile": {"name": "System"},
            "Profile 1": {"name": "Temp", "is_ephemeral": true},
            "Profile 2": {"name": "Hidden", "is_omitted_from_profile_list": true},
            "Profile 3": {"name": "G", "is_guest": true},
            "Profile 4": {"name": "B", "is_ephemeral": false}
        }}}"#;
        assert_eq!(parse_local_state(text), [p("Default", "A"), p("Profile 4", "B")]);
    }

    #[test]
    fn a_file_that_is_not_a_local_state_or_has_strange_values_gives_what_it_can() {
        assert!(parse_local_state("").is_empty());
        assert!(parse_local_state("not json").is_empty());
        assert!(parse_local_state(r#"{"browser": {"x": 1}}"#).is_empty());
        assert!(parse_local_state(r#"{"profile": {"info_cache": []}}"#).is_empty());
        // junk next to the profiles, a profile that is no object, an order that is no list or holds numbers
        let text = r#"{"x": [1, 2], "profile": {"last_used": "Default", "info_cache": {"Default": {"name": "A", "avatar_icon": 3, "x": {}}, "Bad": 5},
            "profiles_order": [3, "Default", null]}}"#;
        assert_eq!(parse_local_state(text), [p("Default", "A")]);
        let text = r#"{"profile": {"info_cache": {"Default": {"name": 7}}, "profiles_order": "Default"}}"#;
        assert_eq!(parse_local_state(text), [p("Default", "Default")]);
    }

    #[test]
    fn each_browser_is_found_by_the_folder_it_is_installed_in() {
        let local = Path::new(r"C:\Users\a\AppData\Local");
        let data = |exe: &str| user_data_dir(Path::new(exe), local);
        assert_eq!(data(r"C:\Program Files\Google\Chrome\Application\chrome.exe"), Some(local.join(r"Google\Chrome\User Data")));
        assert_eq!(data(r"c:\program files\google\chrome\application\CHROME.EXE"), Some(local.join(r"Google\Chrome\User Data")), "any letter case");
        assert_eq!(data(r"C:\Users\a\AppData\Local\Google\Chrome SxS\Application\chrome.exe"), Some(local.join(r"Google\Chrome SxS\User Data")));
        assert_eq!(data(r"C:\Program Files\Google\Chrome Beta\Application\chrome.exe"), Some(local.join(r"Google\Chrome Beta\User Data")));
        assert_eq!(data(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"), Some(local.join(r"Microsoft\Edge\User Data")));
        assert_eq!(data(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"), Some(local.join(r"BraveSoftware\Brave-Browser\User Data")));
        assert_eq!(data("C:/Users/a/AppData/Local/Vivaldi/Application/vivaldi.exe"), Some(local.join(r"Vivaldi\User Data")), "forward slashes");
    }

    #[test]
    fn a_program_that_is_not_an_installed_browser_has_no_profiles() {
        let local = Path::new(r"C:\L");
        let data = |exe: &str| user_data_dir(Path::new(exe), local);
        assert_eq!(data(r"C:\Program Files\Google\Chrome\Application\notepad.exe"), None, "another program in the folder");
        assert_eq!(data(r"C:\Tools\chrome.exe"), None, "a chrome.exe somewhere else");
        assert_eq!(data(r"C:\Program Files\Google\Chrome\chrome.exe"), None, "not in Application");
        assert_eq!(data(r"C:\Program Files\NotGoogle\Chrome\Application\chrome.exe"), None);
        assert_eq!(data(r"C:\Program Files\Google\Chrome\Application\msedge.exe"), None, "the name must be the browser's of that folder");
        assert_eq!(data(r"C:\Program Files\Microsoft\Edge\Application\msedge_proxy.exe"), None);
        assert_eq!(data(""), None);
    }

    #[test]
    fn the_profile_is_given_in_quotes_as_the_browsers_own_shortcuts_give_it() {
        assert_eq!(launch_args("Profile 4").as_deref(), Some(r#"--profile-directory="Profile 4""#));
        assert_eq!(launch_args("Default").as_deref(), Some(r#"--profile-directory="Default""#));
        assert_eq!(launch_args(r"odd\").as_deref(), Some(r#"--profile-directory="odd\\""#), "a closing backslash is doubled");
        assert_eq!(launch_args(r#"a" --incognito ""#), None, "a quote would end the name");
        assert_eq!(launch_args("a\nb"), None);
        assert_eq!(launch_args("  "), None);
    }

    #[test]
    fn the_arguments_a_button_starts_with_name_its_profile() {
        assert_eq!(profile_in_args(r#"--profile-directory="Profile 4""#).as_deref(), Some("Profile 4"));
        assert_eq!(profile_in_args(r#"--flag --profile-directory="Profile 4" --other"#).as_deref(), Some("Profile 4"));
        assert_eq!(profile_in_args("--profile-directory=Default --x").as_deref(), Some("Default"));
        assert_eq!(profile_in_args(r#"--profile-directory="""#), None);
        assert_eq!(profile_in_args("--new-window"), None);
        assert_eq!(profile_in_args(""), None);
        // what `launch_args` writes is read back
        assert_eq!(profile_in_args(&launch_args("Profile 12").unwrap()).as_deref(), Some("Profile 12"));
    }

    #[test]
    fn a_profiles_window_is_known_by_its_id_but_the_first_profile_and_a_plain_shortcut_are_not() {
        assert!(key_is_profile("chrome.userdata.profile4", "Profile 4"));
        assert!(key_is_profile("msedge.userdata.profile1", "Profile 1"));
        assert!(!key_is_profile("chrome.userdata.profile4", "Profile 14"));
        assert!(!key_is_profile("chrome.userdata.profile14", "Profile 4"));
        assert!(!key_is_profile("chrome", "Default"));
        assert!(!key_is_profile(r"c:\program files\google\chrome\application\chrome.exe", "Default"));
        assert!(!key_is_profile("chrome.userdata.", ""));
    }

    #[test]
    fn the_button_s_own_profile_is_found_by_its_arguments_then_by_its_id() {
        let all = [p("Default", "A"), p("Profile 4", "B"), p("Profile 5", "C")];
        assert_eq!(current_profile("chrome.userdata.profile4", r#"--profile-directory="Profile 4""#, &all).as_deref(), Some("Profile 4"));
        assert_eq!(current_profile("chrome", r#"--profile-directory="default""#, &all).as_deref(), Some("Default"), "the folder's own spelling");
        assert_eq!(current_profile("chrome.userdata.profile5", "", &all).as_deref(), Some("Profile 5"), "a pin that kept only the id");
        assert_eq!(current_profile("chrome", "", &all), None, "the browser itself");
        assert_eq!(current_profile(r"c:\a\chrome.exe", "--new-window", &all), None);
    }

    #[test]
    fn only_a_browser_with_two_profiles_or_more_lists_them_and_never_the_buttons_own() {
        let all = [p("Default", "A"), p("Profile 4", "B"), p("Profile 5", "C")];
        assert_eq!(others(&all, None), all, "the browser itself: every profile");
        assert_eq!(others(&all, Some("profile 4")), [p("Default", "A"), p("Profile 5", "C")]);
        assert_eq!(others(&all[..2], Some("Default")), [p("Profile 4", "B")], "two profiles: the other one");
        assert!(others(&all[..1], None).is_empty(), "one profile: nothing to choose");
        assert!(others(&[], None).is_empty());
        assert_eq!(others(&all, Some("Profile 9")), all, "a profile that is gone hides nothing");
    }

    #[test]
    fn a_file_caught_half_written_is_no_list_but_a_file_without_profiles_is_an_empty_one() {
        assert_eq!(read_state(r#"{"profile": {"info_cache": {"Default": {"na"#), None);
        assert_eq!(read_state(""), None);
        assert_eq!(read_state(r#"{"browser": {}}"#), Some(Vec::new()));
        assert_eq!(read_state(r#"{"profile": {"info_cache": {"Default": {"name": "A"}}}}"#), Some(vec![p("Default", "A")]));
    }

    #[test]
    fn a_read_that_failed_is_not_kept_and_the_next_one_reads_the_file_again() {
        let (file, t0) = (Path::new(r"C:\L\User Data\Local State"), SystemTime::UNIX_EPOCH);
        let t1 = t0 + std::time::Duration::from_secs(1);
        let mut cache = HashMap::new();
        let mut reads = 0;
        assert!(kept_or_read(&mut cache, file, t0, || { reads += 1; None }).is_empty(), "locked or half written");
        assert!(cache.is_empty());
        let two = vec![p("Default", "A"), p("Profile 1", "B")];
        assert_eq!(kept_or_read(&mut cache, file, t0, || { reads += 1; Some(two.clone()) }), two, "the same time, read again");
        assert_eq!(kept_or_read(&mut cache, file, t0, || { reads += 1; None }), two, "kept: not read");
        assert_eq!(reads, 2);
        // the file changed: a failed read gives nothing (the list kept is of another time); the next good read is kept
        assert!(kept_or_read(&mut cache, file, t1, || None).is_empty());
        assert_eq!(kept_or_read(&mut cache, file, t1, || Some(vec![p("Default", "A")])), [p("Default", "A")]);
    }

    #[test]
    fn a_button_with_another_user_data_folder_or_an_installed_site_lists_no_profiles() {
        assert!(uses_default_store(""));
        assert!(uses_default_store(r#"--profile-directory="Profile 4""#));
        assert!(!uses_default_store(r#"--user-data-dir="D:\x" --profile-directory="Default""#));
        assert!(!uses_default_store(r"--user-data-dir=D:\x"));
        assert!(!uses_default_store(r#"--profile-directory="Default" --app-id=abcdefghijklmnop"#));
        let chrome = Launch::Exe { path: PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"), args: r#"--user-data-dir="D:\x""#.into() };
        assert!(for_menu("chrome", None, Some(&chrome)).is_empty(), "nothing is read from %LOCALAPPDATA%");
    }

    #[test]
    fn something_that_is_not_a_browser_is_not_read_at_all() {
        assert!(for_menu("k", None, None).is_empty());
        assert!(for_menu("k", Some(Path::new(r"C:\Windows\notepad.exe")), None).is_empty());
        assert!(for_menu("k", None, Some(&Launch::Packaged("Microsoft.Paint_8wekyb3d8bbwe!App".into()))).is_empty());
    }
}
