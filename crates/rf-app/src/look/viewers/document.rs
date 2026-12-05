//! Documents shown without the program that made them: Word and OpenDocument text, RTF and
//! HTML as formatted text; Excel and OpenDocument workbooks as a grid with column letters, row
//! numbers and a tab per sheet; PowerPoint and OpenDocument presentations as their slides with a
//! list of them on the left; SQLite databases, crash dumps and prefetch files as a summary
//! (`rf_win::docs` reads them all). Text and structure only: no fonts, pictures or page layout.
//!
//! The file is read on a background thread; "Opening…" shows until it is ready.

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::viewer::{Prepared, Probe, Viewer};
use crate::t;
use crate::theme::Palette;
use rf_win::docs::{Doc, Kind, Sheet, Slide};

#[derive(Default)]
pub struct DocumentViewer {
    view: Option<Entity<DocView>>,
}

/// What the file turned into, ready to draw.
enum Shown {
    Text(SharedString),
    Sheets(Vec<Rc<Grid>>),
    Slides(Rc<Vec<Slide>>),
}

/// One sheet and how wide its columns are drawn.
struct Grid {
    sheet: Sheet,
    widths: Vec<f32>,
    /// Columns that hold something (the grid is padded with empty ones past them).
    cols: usize,
}

struct DocView {
    /// None while the file is being read.
    doc: Option<Result<Shown, String>>,
    /// The sheet on screen.
    sheet: usize,
    slides_scroll: ScrollHandle,
}

const ROW_H: f32 = 24.0;
/// The grid is at least this wide: empty columns fill a window the sheet does not, as in Excel.
const GRID_MIN_W: f32 = 1400.0;
const EMPTY_COL_W: f32 = 88.0;

/// "A", "B", … "Z", "AA", … for a column (0-based).
fn column_letters(mut col: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (col % 26) as u8);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

fn grid_of(sheet: Sheet) -> Grid {
    let cols = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut chars = vec![0usize; cols];
    for r in sheet.rows.iter().take(1000) {
        for (i, c) in r.iter().enumerate() {
            chars[i] = chars[i].max(c.text.chars().count());
        }
    }
    // (the interface font is not fixed-width: an average letter, and room for the padding)
    let mut widths: Vec<f32> = chars.iter().map(|&n| (n as f32 * 7.6 + 20.0).clamp(64.0, 360.0)).collect();
    let mut total: f32 = widths.iter().sum();
    while total < GRID_MIN_W {
        widths.push(EMPTY_COL_W);
        total += EMPTY_COL_W;
    }
    Grid { sheet, widths, cols }
}

fn shown(doc: Doc) -> Shown {
    match doc {
        Doc::Markdown(md) => Shown::Text(md.into()),
        // (as Markdown: the toolkit's HTML parser closes the app on many pages, see `html_page_as_text`, issue 802)
        Doc::Html(html) => Shown::Text(super::markdown::html_page_as_text(&html).into()),
        Doc::Sheets(sheets) => Shown::Sheets(sheets.into_iter().map(|s| Rc::new(grid_of(s))).collect()),
        Doc::Slides(slides) => Shown::Slides(Rc::new(slides)),
    }
}

impl DocView {
    /// A workbook: the active sheet as a grid, the sheets' tabs and the sheet's size below it.
    fn sheets(&self, grids: &[Rc<Grid>], p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let active = self.sheet.min(grids.len().saturating_sub(1));
        let Some(grid) = grids.get(active).cloned() else { return div().into_any_element() };
        let rows = grid.sheet.rows.len();
        let number_w = 20.0 + 8.0 * (rows.max(1).ilog10() + 1).max(2) as f32;
        let total: f32 = number_w + grid.widths.iter().sum::<f32>();
        let head_bg = p.tile_bg;

        let mut header = div().flex().flex_row().flex_shrink_0().h(px(ROW_H)).items_center().bg(head_bg).border_b_1().border_color(p.divider).text_color(p.text_secondary).child(div().w(px(number_w)).flex_shrink_0());
        for (ci, w) in grid.widths.iter().enumerate() {
            header = header.child(div().w(px(*w)).h_full().flex_shrink_0().flex().items_center().justify_center().border_l_1().border_color(p.divider).child(column_letters(ci)));
        }
        // one row (only the rows on screen are built: the list below is virtual)
        let g = grid.clone();
        let row = move |ri: usize| -> AnyElement {
            let cells = g.sheet.rows.get(ri).map(Vec::as_slice).unwrap_or(&[]);
            let mut line = div().flex().flex_row().h(px(ROW_H)).items_center().border_b_1().border_color(p.divider).child(
                div().w(px(number_w)).h_full().flex_shrink_0().flex().items_center().justify_center().bg(head_bg).text_color(p.text_secondary).child((ri + 1).to_string()),
            );
            for (ci, w) in g.widths.iter().enumerate() {
                let cell = cells.get(ci);
                line = line.child(
                    div()
                        .w(px(*w))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .px(px(6.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .border_l_1()
                        .border_color(p.divider)
                        // numbers and dates sit on the right, as a sheet shows them
                        .when(cell.is_some_and(|c| c.num), |d| d.justify_end())
                        .children(cell.filter(|c| !c.text.is_empty()).map(|c| SharedString::from(c.text.clone()))),
                );
            }
            line.into_any_element()
        };
        let list = uniform_list(("dl-sheet-rows", active), rows, move |range, _window, _cx| range.map(&row).collect())
            .w(px(total))
            .flex_1()
            // a sideways wheel scrolls the grid (the outer box), not the rows
            .map(|mut l| {
                l.style().restrict_scroll_to_axis = Some(true);
                l
            });

        let tabs = (grids.len() > 1).then(|| {
            div().id("dl-sheet-tabs").flex().flex_row().items_center().gap_1().flex_1().min_w_0().overflow_x_scroll().children(grids.iter().enumerate().map(|(i, g)| {
                let on = i == active;
                div()
                    .id(("dl-sheet-tab", i))
                    .flex_shrink_0()
                    .h(px(24.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .whitespace_nowrap()
                    .when(on, |d| d.bg(p.selection).text_color(p.text))
                    .when(!on, |d| d.text_color(p.text_secondary).hover(|d| d.bg(p.hover)))
                    .child(SharedString::from(crate::rtl::display_text(&g.sheet.name)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.sheet = i;
                        cx.notify();
                    }))
            }))
        });
        let size = if rows == 0 {
            t!("Boş").to_string()
        } else {
            format!("{rows}{} {} × {} {}", if grid.sheet.cut { "+" } else { "" }, t!("satır"), grid.cols, t!("sütun"))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.content_bg)
            .text_color(p.text)
            .text_sm()
            // the letters stay on top; the whole grid scrolls sideways, the rows up and down
            .child(div().id(("dl-sheet", active)).flex_1().min_h_0().overflow_scroll().child(div().flex().flex_col().w(px(total)).h_full().child(header).child(list)))
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(34.))
                    .px_2()
                    .gap_3()
                    .flex()
                    .flex_row()
                    .items_center()
                    .border_t_1()
                    .border_color(p.divider)
                    .bg(head_bg)
                    .text_xs()
                    .children(tabs)
                    .child(div().flex_1())
                    .child(div().flex_shrink_0().px_2().text_color(p.text_secondary).child(size)),
            )
            .into_any_element()
    }

    /// A presentation: its slides one under another, and their titles on the left to jump with.
    fn slides(&self, slides: &Rc<Vec<Slide>>, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::text::TextView;
        let title = |i: usize, s: &Slide| if s.title.is_empty() { format!("{} {}", t!("Slayt"), i + 1) } else { crate::rtl::display_text(&s.title) };
        let current = self.slides_scroll.top_item();
        let list = div()
            .id("dl-slide-list")
            .w(px(200.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .bg(p.tile_bg)
            .border_r_1()
            .border_color(p.divider)
            .py_2()
            .text_sm()
            .child(div().px_4().pb_2().text_xs().text_color(p.text_tertiary).child(format!("{} {}", slides.len(), t!("slayt"))))
            .children(slides.iter().enumerate().map(|(i, s)| {
                let on = i == current;
                div()
                    .id(("dl-slide-link", i))
                    .mx_1()
                    .h(px(30.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .rounded(px(4.))
                    .when(on, |d| d.bg(p.hover).text_color(p.text))
                    .when(!on, |d| d.text_color(p.text_secondary).hover(|d| d.bg(p.hover)))
                    // (the mark of the slide on screen, as the sidebar's own selection has)
                    .child(div().w(px(3.)).h(px(16.)).rounded(px(2.)).when(on, |d| d.bg(p.accent)))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(title(i, s)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.slides_scroll.scroll_to_item(i);
                        cx.notify();
                    }))
            }));
        let page = div()
            .id("dl-slides")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.slides_scroll)
            // (the list marks the slide on screen)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .px_8()
            .children(slides.iter().enumerate().map(|(i, s)| {
                div()
                    .pt_6()
                    .pb_4()
                    .when(i > 0, |d| d.border_t_1().border_color(p.divider))
                    .child(div().pb_2().mb_3().border_b_1().border_color(p.divider).text_2xl().font_weight(FontWeight::SEMIBOLD).child(title(i, s)))
                    .child(TextView::markdown(("dl-slide", i), SharedString::from(s.body.clone())))
            }));
        div().size_full().flex().flex_row().bg(p.content_bg).text_color(p.text).child(list).child(page).into_any_element()
    }
}

impl Render for DocView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::text::TextView;
        let p = Palette::for_window(window);
        match &self.doc {
            None => div().size_full().p_6().text_sm().text_color(p.text_secondary).child(t!("Açılıyor…")).into_any_element(),
            Some(Err(e)) => div().size_full().p_4().text_color(p.danger).child(crate::i18n::td(e)).into_any_element(),
            Some(Ok(Shown::Text(md))) => div()
                .id("dl-doc-scroll")
                .size_full()
                .overflow_y_scroll()
                .bg(p.content_bg)
                .text_color(p.text)
                .px_8()
                .py_6()
                .child(TextView::markdown("dl-doc", md.clone()))
                .into_any_element(),
            Some(Ok(Shown::Sheets(grids))) => self.sheets(&grids.clone(), p, cx),
            Some(Ok(Shown::Slides(slides))) => self.slides(&slides.clone(), p, cx),
        }
    }
}

fn kind(f: &Probe) -> Option<Kind> {
    if !f.is_file() {
        return None;
    }
    rf_win::docs::kind_of(&f.ext, &f.head)
}

impl Viewer for DocumentViewer {
    fn name(&self) -> &'static str {
        "document"
    }
    fn priority(&self) -> i32 {
        // ahead of the archive viewer (a docx is a zip) and the text viewer (HTML, RTF)
        -4
    }
    fn can_handle(&self, f: &Probe) -> bool {
        kind(f).is_some()
    }
    fn prepare(&mut self, f: &Probe, cx: &mut App) -> Prepared {
        let (path, kind) = (f.path.clone(), kind(f));
        self.view = Some(cx.new(|cx| {
            if let Some(kind) = kind {
                let task = cx.background_spawn(async move { rf_win::docs::read(&path, kind, &|s| crate::i18n::t(s).to_string()).map_err(|e| format!("{e:#}")) });
                cx.spawn(async move |this, cx| {
                    let doc = task.await;
                    let _ = this.update(cx, |v: &mut DocView, cx| {
                        v.doc = Some(doc.map(shown));
                        cx.notify();
                    });
                })
                .detach();
            }
            DocView { doc: None, sheet: 0, slides_scroll: ScrollHandle::new() }
        }));
        Prepared::new(if matches!(kind, Some(Kind::Xlsx | Kind::Ods)) { (1100.0, 720.0) } else { (900.0, 760.0) }, super::file_name(&f.path))
    }
    fn render(&mut self, _window: &mut Window, _cx: &mut App) -> AnyElement {
        match &self.view {
            Some(v) => v.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }
    fn cleanup(&mut self) {
        self.view = None;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn column_letters_run_like_a_sheets() {
        let got: Vec<String> = [0, 1, 25, 26, 27, 51, 52, 701, 702].iter().map(|&c| super::column_letters(c)).collect();
        assert_eq!(got, ["A", "B", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"]);
    }
}
