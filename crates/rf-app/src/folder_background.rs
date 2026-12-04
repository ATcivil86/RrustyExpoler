//! Native file-pane pictures. File discovery runs off the UI thread; a chosen picture
//! stays stable until navigation or configuration changes, never on every repaint.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSettings {
    pub enabled: bool,
    /// A single image or a directory containing images.
    pub source: Option<PathBuf>,
    pub sources: Vec<PathBuf>,
    pub recursive: bool,
    pub random: bool,
    /// Four corners, center, stretch, cover; the same numbering as ExplorerBgTool.
    pub position: u8,
    pub opacity: f32,
    /// Bounding box for corner/center pictures, in logical pixels.
    pub width: u32,
    pub height: u32,
    pub auto_size: bool,
    pub margin: u32,
    pub in_dialogs: bool,
    pub rules: Vec<FolderRule>,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self { enabled: false, source: None, sources: Vec::new(), recursive: true, random: true, position: 3, opacity: 0.31,
            width: 400, height: 600, auto_size: true, margin: 12, in_dialogs: false, rules: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FolderRule {
    pub folder: PathBuf,
    pub source: PathBuf,
    #[serde(default)]
    pub descendants: bool,
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn matching_rule<'a>(settings: &'a BackgroundSettings, folder: &Path) -> Option<&'a FolderRule> {
    let key = path_key(folder);
    settings.rules.iter().filter(|r| {
        let root = path_key(&r.folder);
        key == root || (r.descendants && key.starts_with(&(root + "\\")))
    }).max_by_key(|r| path_key(&r.folder).len())
}

#[cfg(test)]
fn source_for(settings: &BackgroundSettings, folder: &Path) -> Option<PathBuf> {
    matching_rule(settings, folder).map(|r| r.source.clone()).or_else(|| settings.source.clone())
}

fn is_picture(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["png", "jpg", "jpeg", "webp", "bmp"].iter().any(|ext| e.eq_ignore_ascii_case(ext))
    })
}

fn collect_pictures(sources: &[PathBuf], recursive: bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending: Vec<_> = sources.iter().cloned().map(|p| (p, 0)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut budget = 100_000usize;
    while let Some((path, depth)) = pending.pop() {
        if budget == 0 || files.len() >= 4096 { break; }
        budget -= 1;
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        // Do not follow junctions/symlinks into cycles or outside the selected libraries.
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 { continue; }
        }
        if meta.file_type().is_symlink() || !seen.insert(path_key(&path)) { continue; }
        if meta.is_file() {
            if is_picture(&path) { files.push(path); }
        } else if meta.is_dir() && (depth == 0 || recursive) && depth < 64 {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.take(budget).filter_map(Result::ok) {
                    pending.push((entry.path(), depth + 1));
                }
            }
        }
    }
    files.sort();
    files
}

fn choose_picture(sources: &[PathBuf], random: bool, recursive: bool) -> Option<PathBuf> {
    let mut files = collect_pictures(sources, recursive);
    files.sort();
    if files.is_empty() { return None; }
    let index = if random {
        use std::hash::{BuildHasher, Hasher};
        std::collections::hash_map::RandomState::new().build_hasher().finish() as usize % files.len()
    } else { 0 };
    // A gallery may contain damaged files or files with a misleading extension.
    // Try the remaining candidates instead of leaving the background blank.
    files.rotate_left(index);
    files.into_iter().find(|path| valid_dimensions(path).is_some())
}

fn valid_dimensions(path: &Path) -> Option<(u32, u32)> {
    image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
        .filter(|&(w, h)| w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 64_000_000)
}

pub struct BackgroundView {
    key: Option<(PathBuf, BackgroundSettings)>,
    picture: Option<PathBuf>,
    dimensions: (u32, u32),
    task: Option<Task<()>>,
}

impl BackgroundView {
    pub fn new() -> Self { Self { key: None, picture: None, dimensions: (1, 1), task: None } }

    pub fn configure(&mut self, folder: PathBuf, settings: BackgroundSettings, cx: &mut Context<Self>) {
        let key = (folder, settings);
        if self.key.as_ref() == Some(&key) { return; }
        self.picture = None;
        self.task = None;
        self.key = Some(key.clone());
        if !key.1.enabled { cx.notify(); return; }
        let sources = if let Some(rule) = matching_rule(&key.1, &key.0) {
            vec![rule.source.clone()]
        } else {
            key.1.source.iter().cloned().chain(key.1.sources.iter().cloned()).collect()
        };
        let random = key.1.random;
        let recursive = key.1.recursive;
        let work = cx.background_spawn(async move {
            let picture = choose_picture(&sources, random, recursive);
            let dimensions = picture.as_ref().and_then(|p| valid_dimensions(p)).unwrap_or((1, 1));
            (picture, dimensions)
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let (picture, dimensions) = work.await;
            let _ = this.update(cx, |view, cx| {
                if view.key.as_ref() == Some(&key) {
                    view.picture = picture;
                    view.dimensions = dimensions;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

impl Render for BackgroundView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut layer = div().absolute().inset_0().overflow_hidden();
        if let (Some(path), Some((_, settings))) = (&self.picture, &self.key) {
            let opacity = if settings.opacity.is_finite() { settings.opacity.clamp(0., 1.) } else { 0.31 };
            // GPUI only preserves the async loading state for elements with an ID.
            // Without this, an image that wasn't ready during layout could stay blank
            // until another user interaction happened to redraw the view.
            let mut picture = img(path.clone()).id("folder-background-picture").opacity(opacity);
            if settings.position >= 5 {
                picture = picture.size_full().object_fit(if settings.position == 5 { ObjectFit::Fill } else { ObjectFit::Cover });
            } else {
                let margin = px(settings.margin.min(200) as f32);
                layer = layer.p(margin).flex();
                layer = match settings.position {
                    0 => layer.items_start().justify_start(),
                    1 => layer.items_start().justify_end(),
                    2 => layer.items_end().justify_start(),
                    4 => layer.items_center().justify_center(),
                    _ => layer.items_end().justify_end(),
                };
                let (width, height) = if settings.auto_size {
                    (self.dimensions.0.max(1) as f32, self.dimensions.1.max(1) as f32)
                } else {
                    fitted_size(self.dimensions, (settings.width, settings.height))
                };
                picture = picture.w(px(width)).h(px(height)).flex_shrink_0().max_w_full().max_h_full()
                    .object_fit(ObjectFit::Contain);
            }
            layer = layer.child(picture);
        }
        layer
    }
}

fn fitted_size(image: (u32, u32), limit: (u32, u32)) -> (f32, f32) {
    let (w, h) = (image.0.max(1) as f32, image.1.max(1) as f32);
    let scale = (limit.0.clamp(32, 2048) as f32 / w).min(limit.1.clamp(32, 2048) as f32 / h);
    (w * scale, h * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn longest_matching_rule_wins_without_matching_siblings() {
        let settings = BackgroundSettings {
            source: Some("default.png".into()),
            rules: vec![
                FolderRule { folder: "C:\\Art".into(), source: "art.png".into(), descendants: true },
                FolderRule { folder: "c:\\art\\Work".into(), source: "work.png".into(), descendants: false },
            ], ..Default::default()
        };
        assert_eq!(source_for(&settings, Path::new("C:/ART/Work/")), Some("work.png".into()));
        assert_eq!(source_for(&settings, Path::new("C:/Art/Work/Sub")), Some("art.png".into()));
        assert_eq!(source_for(&settings, Path::new("C:/Artist")), Some("default.png".into()));
    }

    #[::core::prelude::v1::test]
    fn old_settings_do_not_enable_the_feature() {
        let settings: BackgroundSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.enabled);
        assert!(!settings.in_dialogs);
        assert_eq!(settings.position, 3);
    }

    #[::core::prelude::v1::test]
    fn missing_sources_and_unsupported_files_have_no_picture() {
        assert_eq!(choose_picture(&["does-not-exist/image.png".into()], true, true), None);
        assert!(is_picture(Path::new("IMAGE.PNG")));
        assert!(!is_picture(Path::new("animation.gif")));
    }

    #[::core::prelude::v1::test]
    fn landscape_image_has_no_portrait_box_padding() {
        assert_eq!(fitted_size((800, 400), (400, 600)), (400., 200.));
        assert_eq!(fitted_size((200, 600), (400, 600)), (200., 600.));
    }

    #[::core::prelude::v1::test]
    fn invalid_gallery_entry_does_not_hide_valid_pictures() {
        let root = std::env::temp_dir().join(format!("rf-bg-valid-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a-broken.png"), b"not an image").unwrap();
        image::RgbaImage::new(2, 3).save(root.join("b-valid.png")).unwrap();
        assert_eq!(choose_picture(&[root.clone()], false, false), Some(root.join("b-valid.png")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[::core::prelude::v1::test]
    fn libraries_recurse_and_deduplicate() {
        let root = std::env::temp_dir().join(format!("rf-bg-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("deep/sub")).unwrap();
        std::fs::write(root.join("one.png"), b"test").unwrap();
        std::fs::write(root.join("deep/sub/two.jpg"), b"test").unwrap();
        let sources = vec![root.clone(), root.join("deep")];
        assert_eq!(collect_pictures(&sources, true).len(), 2);
        assert_eq!(collect_pictures(&[root.clone()], false).len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
