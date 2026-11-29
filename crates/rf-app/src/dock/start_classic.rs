//! The classic Start menu's "Tüm uygulamalar" page: the Start menu's own folders (Startup, Accessories, a program's folder...) with the
//! shortcuts in them, as the old Start menu had them, instead of the flat list of apps. A child module of `start.rs`.
//!
//! WHERE IT COMES FROM. The two "Programs" folders of the Start menu (the user's and the machine's), merged: a folder that is in both is
//! one folder with the shortcuts of both. It is read on a worker thread when the page is opened (a few hundred entries at most), a
//! folder opens and closes with a click, and a shortcut is started the way the shell starts it (`open_in_shell`), so the shortcut's own
//! arguments, working folder and "run as" settings are kept.

use std::collections::BTreeMap;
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

impl StartView {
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
        // what is on the screen: a closed folder hides what is under it
        let mut shown: Vec<TreeNode> = Vec::new();
        let mut hide_below: Option<usize> = None;
        for node in &self.classic_tree {
            if let Some(d) = hide_below {
                if node.depth > d {
                    continue;
                }
                hide_below = None;
            }
            if node.dir && !self.classic_open.contains(&node.key) {
                hide_below = Some(node.depth);
            }
            shown.push(node.clone());
        }
        let mut list = v_flex().id("classic-all-list").flex_1().min_h_0().overflow_y_scroll();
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
                    .hover(move |s| s.bg(hover))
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
