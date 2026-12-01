//! The classic Start menu's "Tüm uygulamalar" page: the Start menu's own folders (Startup, Accessories, a program's folder...) with the
//! shortcuts in them, as the old Start menu had them, instead of the flat list of apps. A child module of `start.rs`.
//!
//! WHERE IT COMES FROM. The two "Programs" folders of the Start menu (the user's and the machine's), merged: a folder that is in both is
//! one folder with the shortcuts of both. It is read on a worker thread when the page is opened (a few hundred entries at most), a
//! folder opens and closes with a click, and a shortcut is started the way the shell starts it (`open_in_shell`), so the shortcut's own
//! arguments, working folder and "run as" settings are kept.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use super::*;

/// One row of the tree, in the order it is shown (a folder, then what is in it).
#[derive(Clone)]
pub(super) struct TreeNode {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    pub depth: usize,
    /// The folder's place under "Programs", lower case: what the open folders are remembered by.
    pub key: String,
}

#[derive(Default)]
struct Dir {
    dirs: BTreeMap<String, (String, PathBuf, Dir)>,
    files: BTreeMap<String, (String, PathBuf)>,
}

fn is_shortcut(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "lnk" | "url" | "appref-ms"))
}

fn fill(dir: &mut Dir, folder: &Path, depth: usize) {
    // (a loop in the folders' own links is not followed far)
    if depth > 6 {
        return;
    }
    let Ok(read) = std::fs::read_dir(folder) else { return };
    for entry in read.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            let child = dir.dirs.entry(name.to_lowercase()).or_insert_with(|| (name.clone(), path.clone(), Dir::default()));
            fill(&mut child.2, &path, depth + 1);
        } else if is_shortcut(&path) {
            let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
            dir.files.entry(stem.to_lowercase()).or_insert((stem, path));
        }
    }
}

fn flatten(dir: &Dir, depth: usize, prefix: &str, out: &mut Vec<TreeNode>) {
    for (lower, (name, path, child)) in &dir.dirs {
        let key = format!("{prefix}{lower}\\");
        // (a folder with nothing in it is not shown)
        if child.dirs.is_empty() && child.files.is_empty() {
            continue;
        }
        out.push(TreeNode { path: path.clone(), name: name.clone(), dir: true, depth, key: key.clone() });
        flatten(child, depth + 1, &key, out);
    }
    for (name, path) in dir.files.values() {
        out.push(TreeNode { path: path.clone(), name: name.clone(), dir: false, depth, key: String::new() });
    }
}

/// Reads both Start menus' "Programs" folders: blocks (the disk), so a worker thread.
pub(super) fn read_tree() -> Vec<TreeNode> {
    let mut root = Dir::default();
    let sub = r"Microsoft\Windows\Start Menu\Programs";
    for var in ["APPDATA", "ProgramData"] {
        if let Some(base) = std::env::var_os(var) {
            fill(&mut root, &Path::new(&base).join(sub), 0);
        }
    }
    let mut out = Vec::new();
    flatten(&root, 0, "", &mut out);
    out
}

/// The rows of the tree that are on the screen (their places in it): a closed folder hides what is under it.
fn shown_rows(tree: &[TreeNode], open: &HashSet<String>) -> Vec<usize> {
    let mut shown = Vec::new();
    let mut hide_below: Option<usize> = None;
    for (i, node) in tree.iter().enumerate() {
        if let Some(d) = hide_below {
            if node.depth > d {
                continue;
            }
            hide_below = None;
        }
        if node.dir && !open.contains(&node.key) {
            hide_below = Some(node.depth);
        }
        shown.push(i);
    }
    shown
}

/// The keyboard's row after Up or Down among `n` rows. No row yet: Down takes the first, Up the last (the search field is below the
/// list). Past either end there is no row again.
fn step(at: Option<usize>, up: bool, n: usize) -> Option<usize> {
    match at {
        _ if n == 0 => None,
        None => Some(if up { n - 1 } else { 0 }),
        Some(i) if up => i.min(n).checked_sub(1),
        Some(i) => (i + 1 < n).then_some(i + 1),
    }
}

impl StartView {
    /// A key on the classic menu's own pages. True when it was used.
    pub(super) fn classic_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.page {
            Page::Home => self.classic_home_key(key, window, cx),
            Page::All => self.classic_all_key(key, cx),
        }
    }

    /// The home page: the rows are the pinned apps, "all apps", then the places at the right. Left and Right change the column.
    fn classic_home_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let pins = self.pin_cells.len();
        let total = pins + 1 + super::home::classic_places().len();
        match key {
            "up" | "down" => {
                self.classic_hi = step(self.classic_hi, key == "up", total);
                if let Some(i) = self.classic_hi.filter(|&i| i < pins) {
                    self.classic_scroll.scroll_to_item(i);
                }
            }
            "left" | "right" if self.classic_hi.is_some() => {
                self.classic_hi = Some(if key == "right" { pins + 1 } else { 0 });
                if key == "left" {
                    self.classic_scroll.scroll_to_item(0);
                }
            }
            "enter" => {
                let Some(i) = self.classic_hi else { return false };
                if i < pins {
                    if let Some(app) = self.pin_cells.get(i).and_then(|&a| self.apps.get(a)).cloned() {
                        self.launch_app(app, cx);
                    }
                } else if i == pins {
                    self.set_page(Page::All, window, cx);
                } else if let Some(&(_, _, what)) = super::home::classic_places().get(i - pins - 1) {
                    self.classic_side(what, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// "All apps": Up and Down walk the rows on the screen, Right opens a folder, Left closes it, Enter does what a click does.
    fn classic_all_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let shown = shown_rows(&self.classic_tree, &self.classic_open);
        let node = self.classic_hi.and_then(|i| shown.get(i)).map(|&i| self.classic_tree[i].clone());
        match (key, node) {
            ("up" | "down", _) => {
                self.classic_hi = step(self.classic_hi, key == "up", shown.len());
                if let Some(i) = self.classic_hi {
                    self.classic_scroll.scroll_to_item(i);
                }
            }
            ("enter", Some(n)) if n.dir => self.classic_toggle(n.key, cx),
            ("enter", Some(n)) => self.classic_start(n.path, cx),
            ("right", Some(n)) if n.dir && !self.classic_open.contains(&n.key) => self.classic_toggle(n.key, cx),
            ("left", Some(n)) if n.dir && self.classic_open.contains(&n.key) => self.classic_toggle(n.key, cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Starts reading the tree for this opening of the page (the list of the last one stays on the screen until the new one is there).
    pub(super) fn load_classic_tree(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move { read_tree() });
        self._classic_task = Some(cx.spawn(async move |this, cx| {
            let tree = work.await;
            let _ = this.update(cx, |me, cx| {
                me.classic_tree = tree;
                cx.notify();
            });
        }));
    }

    /// A folder was clicked: it opens or closes.
    fn classic_toggle(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.classic_open.remove(&key) {
            self.classic_open.insert(key);
        }
        cx.notify();
    }

    /// A shortcut was clicked: the shell starts it.
    fn classic_start(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        Self::open_in_shell(path);
        self.finish(cx);
    }

    pub(super) fn render_classic_all(&mut self, pal: Palette, theme: ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let (secondary, hover) = (pal.text_secondary().hsla(), pal.hover_fill().hsla());
        let sel_fill = theme.selection;
        let shown: Vec<TreeNode> = shown_rows(&self.classic_tree, &self.classic_open).into_iter().map(|i| self.classic_tree[i].clone()).collect();
        let mut list = v_flex().id("classic-all-list").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.classic_scroll);
        for (i, node) in shown.into_iter().enumerate() {
            let open = node.dir && self.classic_open.contains(&node.key);
            let lead: AnyElement = if node.dir {
                Icon::new(if open { L::ChevronDown } else { L::ChevronRight }).size(px(14.)).text_color(secondary).into_any_element()
            } else {
                self.picture(format!("lnk:{}", node.path.to_string_lossy().to_lowercase()), IconSource::File(node.path.clone()), &node.name, 22.0, pal, cx)
            };
            let (key, path) = (node.key.clone(), node.path.clone());
            list = list.child(
                h_flex()
                    .id(("classic-node", i))
                    .h(px(ROW_H - 6.))
                    .flex_shrink_0()
                    .pl(px(10. + node.depth as f32 * 18.))
                    .pr(px(10.))
                    .gap_3()
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .relative()
                    .when(self.classic_hi == Some(i), |d| d.bg(sel_fill).child(theme::selection_pill(&theme)))
                    .when(self.classic_hi != Some(i), |d| d.hover(move |s| s.bg(hover)))
                    .child(div().size(px(22.)).flex_shrink_0().flex().items_center().justify_center().child(lead))
                    .child(div().flex_1().min_w_0().truncate().text_sm().when(node.dir, |d| d.font_weight(FontWeight::MEDIUM)).child(node.name.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if node.dir {
                            this.classic_toggle(key.clone(), cx)
                        } else {
                            this.classic_start(path.clone(), cx)
                        }
                    })),
            );
        }
        if self.classic_tree.is_empty() {
            list = list.child(div().h(px(44.)).px(px(10.)).flex().items_center().text_color(secondary).child(t!("Uygulamalar yükleniyor…")));
        }
        v_flex()
            .size_full()
            .px(px(PAD))
            .child(
                h_flex()
                    .h(px(page::HEAD_H))
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(pal.text().hsla()).child(t!("Tüm uygulamalar")))
                    .child(self.page_button("start-back", t!("Geri"), true, pal, theme, cx)),
            )
            .child(div().h(px(8.)).flex_shrink_0())
            .child(list)
            .child(div().h(px(12.)).flex_shrink_0())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // (explicit names: `super::*` would bring the toolkit's own `test` attribute along and shadow the standard one)
    use super::{Dir, HashSet, TreeNode, fill, flatten, is_shortcut, shown_rows, step};
    use std::path::Path;

    /// A folder of its own under the temp folder, with these files in it; removed when dropped.
    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new(name: &str, files: &[&str]) -> Folder {
            let root = std::env::temp_dir().join(format!("rf-classic-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            for f in files {
                let path = root.join(f);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"").unwrap();
            }
            Folder(root)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tree(folders: &[&Folder]) -> Vec<TreeNode> {
        let mut root = Dir::default();
        for f in folders {
            fill(&mut root, &f.0, 0);
        }
        let mut out = Vec::new();
        flatten(&root, 0, "", &mut out);
        out
    }

    fn rows(tree: &[TreeNode]) -> Vec<(&str, bool, usize)> {
        tree.iter().map(|n| (n.name.as_str(), n.dir, n.depth)).collect()
    }

    #[test]
    fn only_shortcuts_are_listed() {
        for yes in ["a.lnk", "a.LNK", "a.url", "a.appref-ms"] {
            assert!(is_shortcut(Path::new(yes)), "{yes}");
        }
        for no in ["a.exe", "desktop.ini", "lnk", "a.lnk.txt"] {
            assert!(!is_shortcut(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn folders_come_first_by_name_and_empty_ones_are_left_out() {
        let f = Folder::new("order", &["b.lnk", "A.lnk", "readme.txt", "Zeta/z.lnk", "Zeta/Inner/i.url", "Nothing/desktop.ini"]);
        assert_eq!(rows(&tree(&[&f])), [("Zeta", true, 0), ("Inner", true, 1), ("i", false, 2), ("z", false, 1), ("A", false, 0), ("b", false, 0)]);
    }

    #[test]
    fn the_two_start_menus_are_merged() {
        let user = Folder::new("user", &["Startup/mine.lnk", "Both.lnk"]);
        let machine = Folder::new("machine", &["startup/theirs.lnk", "both.lnk"]);
        let t = tree(&[&user, &machine]);
        assert_eq!(rows(&t), [("Startup", true, 0), ("mine", false, 1), ("theirs", false, 1), ("Both", false, 0)]);
        assert!(t[3].path.starts_with(&user.0), "the user's shortcut is the one kept");
    }

    #[test]
    fn folders_deeper_than_the_cap_are_not_read() {
        let f = Folder::new("deep", &["1/2/3/4/5/6/seen.lnk", "1/2/3/4/5/6/7/unseen.lnk"]);
        let t = tree(&[&f]);
        assert!(t.iter().any(|n| n.name == "seen"));
        assert!(!t.iter().any(|n| n.name == "unseen" || n.name == "7"));
    }

    #[test]
    fn a_closed_folder_hides_what_is_under_it() {
        let f = Folder::new("open", &["Outer/Inner/i.lnk", "Outer/o.lnk", "top.lnk"]);
        let t = tree(&[&f]);
        let names = |open: &[&str]| -> Vec<String> {
            let open: HashSet<String> = open.iter().map(|s| s.to_string()).collect();
            shown_rows(&t, &open).into_iter().map(|i| t[i].name.clone()).collect()
        };
        assert_eq!(names(&[]), ["Outer", "top"]);
        assert_eq!(names(&["outer\\"]), ["Outer", "Inner", "o", "top"]);
        assert_eq!(names(&["outer\\inner\\"]), ["Outer", "top"], "an open folder inside a closed one stays hidden");
        assert_eq!(names(&["outer\\", "outer\\inner\\"]), ["Outer", "Inner", "i", "o", "top"]);
    }

    #[test]
    fn the_keyboard_walks_the_rows_and_leaves_at_the_ends() {
        assert_eq!(step(None, false, 3), Some(0));
        assert_eq!(step(None, true, 3), Some(2));
        assert_eq!(step(Some(0), false, 3), Some(1));
        assert_eq!(step(Some(2), false, 3), None);
        assert_eq!(step(Some(0), true, 3), None);
        assert_eq!(step(Some(9), true, 3), Some(2), "rows that went away");
        assert_eq!(step(None, false, 0), None);
    }
}
