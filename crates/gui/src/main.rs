//! marktext-reader GUI：egui 外壳，对应 MarkText desktop（Electron+Vue）。
//! 功能对照原版：侧栏文件树/已打开文件、标签页、目录、文件夹搜索、
//! 查找替换、主题、打字机/专注/源码模式、导出 HTML/PDF、偏好设置、
//! 命令面板、最近文件、文件监听、所见即所得块编辑、中文界面。

mod highlight;
mod i18n;
mod pandoc;
mod pdf;
mod prefs;
mod search;
mod spell;
mod themes;
mod web;

use eframe::egui::{
    self, text::LayoutJob, Color32, FontFamily, FontId, RichText, ScrollArea, TextFormat,
};
use highlight::{highlight, math_pretty, CodeColors};
use themes::{Palette, THEMES};
use i18n::{strings, Lang};
use reader_core::model::{block_plain, inlines_plain, Block, Document, Inline};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant, SystemTime};

// 主题表见 themes.rs（33 套：原版 32 个 *.theme.css + 默认 Light）

// ---------- 标签页 ----------
struct Tab {
    path: Option<PathBuf>,
    source: String,
    doc: Document,
    dirty: bool,
    undo: Vec<String>,
    redo: Vec<String>,
    disk_mtime: Option<SystemTime>,
    changed_on_disk: bool,
    scroll_to_block: Option<usize>,
}
impl Tab {
    fn new(path: Option<PathBuf>, source: String) -> Self {
        let doc = reader_core::parse(&source);
        let disk_mtime = path.as_ref().and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        Self { path, source, doc, dirty: false, undo: vec![], redo: vec![],
               disk_mtime, changed_on_disk: false, scroll_to_block: None }
    }
    fn title(&self, untitled: &str) -> String {
        self.path.as_ref()
            .and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| untitled.to_string())
    }
    fn set_source(&mut self, src: String, record_undo: bool) {
        if record_undo {
            self.undo.push(self.source.clone());
            if self.undo.len() > 100 { self.undo.remove(0); }
            self.redo.clear();
        }
        self.doc = reader_core::parse(&src);
        self.source = src;
        self.dirty = true;
    }
}

#[derive(PartialEq, Clone, Copy)]
enum SideTab { Files, Search, Toc }
#[derive(PartialEq, Clone, Copy)]
enum Mode { Wysiwyg, Source }

struct App {
    tabs: Vec<Tab>,
    active: usize,
    folder: Option<PathBuf>,
    expanded: HashSet<PathBuf>,
    side_tab: SideTab,
    show_sidebar: bool,
    mode: Mode,
    typewriter: bool,
    focus_mode: bool,
    theme_idx: usize,
    lang: Lang,
    font_size: f32,
    line_height: f32,
    max_width: f32,
    auto_save: bool,
    show_line_numbers: bool,
    show_settings: bool,
    show_find: bool,
    find_text: String,
    replace_text: String,
    case_sensitive: bool,
    search_regex: bool,
    search_whole_word: bool,
    follow_system_theme: bool,
    light_theme_idx: usize,
    dark_theme_idx: usize,
    spell_enabled: bool,
    spell_no_underline: bool,
    spell_lang: String,
    spell: spell::SpellChecker,
    show_spell_panel: bool,
    spell_cache: Option<(u64, Vec<(String, usize)>)>,
    show_pandoc: bool,
    pandoc_path: String,
    pandoc_detected: Option<Option<(PathBuf, String)>>, // None=未检测
    prefs_saved: prefs::Preferences,
    prefs_dirty_since: Option<Instant>,
    folder_query: String,
    folder_results: Vec<(PathBuf, usize, String)>,
    command_open: bool,
    command_text: String,
    recent: Vec<PathBuf>,
    status: String,
    editing_block: Option<usize>,
    block_edit_text: String,
    textures: HashMap<String, Option<egui::TextureHandle>>,
    watcher_rx: Option<Receiver<PathBuf>>,
    _watcher: Option<notify::RecommendedWatcher>,
    last_autosave: Instant,
    screenshot_path: Option<PathBuf>,
    frames: u32,
}

impl App {
    fn new(initial: Vec<PathBuf>, screenshot_path: Option<PathBuf>) -> Self {
        let pref = prefs::Preferences::load();
        let mut app = Self {
            tabs: vec![], active: 0, folder: None, expanded: HashSet::new(),
            side_tab: SideTab::Files, show_sidebar: pref.show_sidebar,
            mode: if pref.source_mode { Mode::Source } else { Mode::Wysiwyg },
            typewriter: pref.typewriter, focus_mode: pref.focus_mode,
            theme_idx: themes::theme_index(&pref.theme_id).unwrap_or(0),
            lang: if pref.language == "en" { Lang::En } else { Lang::Zh },
            font_size: pref.font_size, line_height: pref.line_height,
            max_width: pref.max_width, auto_save: pref.auto_save,
            show_line_numbers: pref.show_line_numbers, show_settings: false, show_find: false,
            find_text: String::new(), replace_text: String::new(),
            case_sensitive: pref.search_case_sensitive,
            search_regex: pref.search_regex, search_whole_word: pref.search_whole_word,
            follow_system_theme: pref.follow_system_theme,
            light_theme_idx: themes::theme_index(&pref.light_theme_id)
                .unwrap_or_else(|| themes::first_of(false)),
            dark_theme_idx: themes::theme_index(&pref.dark_theme_id)
                .unwrap_or_else(|| themes::first_of(true)),
            spell_enabled: pref.spellchecker_enabled,
            spell_no_underline: pref.spellchecker_no_underline,
            spell_lang: pref.spellchecker_language.clone(),
            spell: spell::SpellChecker::new(spell::load_custom_dictionary()),
            show_spell_panel: false, spell_cache: None,
            show_pandoc: pref.show_pandoc_convert,
            pandoc_path: pref.pandoc_path.clone(),
            pandoc_detected: None,
            prefs_saved: pref.clone(), prefs_dirty_since: None,
            folder_query: String::new(), folder_results: vec![], command_open: false,
            command_text: String::new(), recent: load_recent(), status: String::new(),
            editing_block: None, block_edit_text: String::new(), textures: HashMap::new(),
            watcher_rx: None, _watcher: None, last_autosave: Instant::now(),
            screenshot_path, frames: 0,
        };
        for p in initial {
            if p.is_dir() { app.open_folder(p); }
            else { app.open_file(p); }
        }
        if app.tabs.is_empty() {
            app.tabs.push(Tab::new(None, "# 未命名\n\n开始写作…\n".into()));
        }
        app
    }

    fn pal(&self) -> Palette { THEMES[self.theme_idx] }

    fn open_file(&mut self, path: PathBuf) {
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(path.as_path())) {
            self.active = i;
            return;
        }
        match std::fs::read_to_string(&path) {
            Ok(src) => {
                self.tabs.push(Tab::new(Some(path.clone()), src));
                self.active = self.tabs.len() - 1;
                self.recent.retain(|p| p != &path);
                self.recent.insert(0, path);
                self.recent.truncate(15);
                save_recent(&self.recent);
                self.start_watcher();
            }
            Err(e) => self.status = format!("{}: {e}", path.display()),
        }
    }

    fn open_folder(&mut self, path: PathBuf) {
        self.expanded.insert(path.clone());
        self.folder = Some(path);
        self.start_watcher();
    }

    /// 文件监听（原版 chokidar watcher 的对应物）：监听文件夹+已打开文件，
    /// 外部变更时未修改的标签自动重载，已修改的提示。
    fn start_watcher(&mut self) {
        use notify::Watcher;
        let (tx, rx) = channel::<PathBuf>();
        let mut watcher = match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                for p in ev.paths { let _ = tx.send(p); }
            }
        }) { Ok(w) => w, Err(_) => return };
        if let Some(f) = &self.folder {
            let _ = watcher.watch(f, notify::RecursiveMode::Recursive);
        }
        for t in &self.tabs {
            if let Some(p) = &t.path {
                if let Some(parent) = p.parent() {
                    let _ = watcher.watch(parent, notify::RecursiveMode::NonRecursive);
                }
            }
        }
        self.watcher_rx = Some(rx);
        self._watcher = Some(watcher);
    }

    fn poll_watcher(&mut self, ctx: &egui::Context) {
        let mut changed: Vec<PathBuf> = vec![];
        if let Some(rx) = &self.watcher_rx {
            while let Ok(p) = rx.try_recv() { changed.push(p); }
        }
        if changed.is_empty() { return; }
        ctx.request_repaint();
        for p in changed {
            for tab in &mut self.tabs {
                if tab.path.as_deref() == Some(p.as_path()) {
                    let mtime = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok());
                    if mtime != tab.disk_mtime {
                        if tab.dirty {
                            tab.changed_on_disk = true;
                        } else if let Ok(src) = std::fs::read_to_string(&p) {
                            tab.doc = reader_core::parse(&src);
                            tab.source = src;
                            tab.disk_mtime = mtime;
                        }
                    }
                }
            }
        }
    }

    fn save_active(&mut self) {
        let s = strings(self.lang);
        let tab = &mut self.tabs[self.active];
        if tab.path.is_none() {
            if let Some(p) = rfd::FileDialog::new().add_filter("Markdown", &["md", "markdown"])
                .set_file_name("未命名.md").save_file() {
                tab.path = Some(p);
            } else { return; }
        }
        let path = tab.path.clone().unwrap();
        match std::fs::write(&path, &tab.source) {
            Ok(()) => {
                tab.dirty = false;
                tab.changed_on_disk = false;
                tab.disk_mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
                self.status = format!("{} {}", s.saved, path.display());
            }
            Err(e) => self.status = format!("{e}"),
        }
    }

    fn current_prefs(&self) -> prefs::Preferences {
        prefs::Preferences {
            theme_id: THEMES[self.theme_idx].id.to_string(),
            follow_system_theme: self.follow_system_theme,
            light_theme_id: THEMES[self.light_theme_idx].id.to_string(),
            dark_theme_id: THEMES[self.dark_theme_idx].id.to_string(),
            language: if self.lang == Lang::En { "en".into() } else { "zh".into() },
            font_size: self.font_size, line_height: self.line_height,
            max_width: self.max_width, auto_save: self.auto_save,
            show_line_numbers: self.show_line_numbers, show_sidebar: self.show_sidebar,
            typewriter: self.typewriter, focus_mode: self.focus_mode,
            source_mode: self.mode == Mode::Source,
            spellchecker_enabled: self.spell_enabled,
            spellchecker_no_underline: self.spell_no_underline,
            spellchecker_language: self.spell_lang.clone(),
            search_regex: self.search_regex,
            search_case_sensitive: self.case_sensitive,
            search_whole_word: self.search_whole_word,
            show_pandoc_convert: self.show_pandoc,
            pandoc_path: self.pandoc_path.clone(),
        }
    }

    /// 偏好变更后防抖 600ms 落盘（拖滑杆不狂写文件）。
    fn persist_prefs(&mut self) {
        let cur = self.current_prefs();
        if cur == self.prefs_saved {
            self.prefs_dirty_since = None;
            return;
        }
        match self.prefs_dirty_since {
            None => self.prefs_dirty_since = Some(Instant::now()),
            Some(t) if t.elapsed() > Duration::from_millis(600) => {
                if cur.save().is_ok() { self.prefs_saved = cur; }
                self.prefs_dirty_since = None;
            }
            _ => {}
        }
    }

    fn search_options(&self) -> search::SearchOptions {
        search::SearchOptions {
            regex: self.search_regex,
            case_sensitive: self.case_sensitive,
            whole_word: self.search_whole_word,
        }
    }

    /// Pandoc 检测结果缓存（只探一次；设置里可重新检测）。
    fn pandoc_info(&mut self) -> Option<(PathBuf, String)> {
        if self.pandoc_detected.is_none() {
            self.pandoc_detected = Some(pandoc::detect(&self.pandoc_path)
                .map(|exe| {
                    let v = pandoc::version(&exe).unwrap_or_default();
                    (exe, v)
                }));
        }
        self.pandoc_detected.clone().flatten()
    }

    fn export_pandoc(&mut self, format: &'static pandoc::ExportFormat) {
        let s = strings(self.lang);
        let Some((exe, _)) = self.pandoc_info() else {
            self.status = s.pandoc_not_found.to_string();
            self.show_settings = true;
            return;
        };
        let tab = &self.tabs[self.active];
        let stem = tab.path.as_ref().and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "untitled".into());
        let ext = format.extension.trim_start_matches('.');
        let Some(out) = rfd::FileDialog::new()
            .add_filter(format.label, &[ext])
            .set_file_name(format!("{stem}{}", format.extension)).save_file()
        else { return };
        let tab = &self.tabs[self.active];
        let title = tab.doc.title();
        let resource_dir = tab.path.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let lang = if self.lang == Lang::En { "en-US" } else { "zh-CN" };
        match pandoc::export(&exe, &tab.source, &out, format, &pandoc::ExportOptions {
            resource_dir: resource_dir.as_deref(),
            title: title.as_deref(),
            language: Some(lang),
        }) {
            Ok(warnings) => {
                self.status = if warnings.is_empty() {
                    format!("{} {}", s.exported, out.display())
                } else {
                    format!("{} {}（pandoc: {}）", s.exported, out.display(),
                        warnings.lines().next().unwrap_or(""))
                };
            }
            Err(e) => self.status = format!("Pandoc: {e}"),
        }
    }

    fn export(&mut self, pdf: bool) {
        let s = strings(self.lang);
        let tab = &self.tabs[self.active];
        let stem = tab.path.as_ref().and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "untitled".into());
        let (ext, data): (&str, Vec<u8>) = if pdf {
            ("pdf", pdf::export_pdf(&tab.doc))
        } else {
            ("html", tab.doc.to_html_page().into_bytes())
        };
        if let Some(p) = rfd::FileDialog::new().add_filter(ext.to_uppercase(), &[ext])
            .set_file_name(format!("{stem}.{ext}")).save_file() {
            match std::fs::write(&p, data) {
                Ok(()) => self.status = format!("{} {}", s.exported, p.display()),
                Err(e) => self.status = format!("{e}"),
            }
        }
    }
}

fn config_dir() -> PathBuf { prefs::config_dir() }
fn load_recent() -> Vec<PathBuf> {
    std::fs::read_to_string(config_dir().join("recent.txt"))
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default()
}
fn save_recent(recent: &[PathBuf]) {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("recent.txt"),
        recent.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"));
}

// ---------- 行内渲染 ----------
struct InlineStyle { size: f32, bold: bool, italic: bool, color: Color32, mono: bool, strike: bool, underline: bool, spell_bad: bool }
fn inlines_job(inlines: &[Inline], base: &InlineStyle, pal: Palette, job: &mut LayoutJob,
               spell: Option<&spell::SpellChecker>) {
    for i in inlines {
        match i {
            Inline::Text(t) => match spell {
                // 拼写检查开启：逐词切分，拼错的词加红色下划线（egui 无波浪线）
                Some(checker) => append_spell_checked(job, t, base, checker),
                None => append(job, t, base),
            },
            Inline::Code(c) => {
                let st = InlineStyle { mono: true, color: pal.accent, ..copy_style(base) };
                append(job, &format!(" {c} "), &st);
            }
            Inline::Emph(c) => inlines_job(c, &InlineStyle { italic: true, ..copy_style(base) }, pal, job, spell),
            Inline::Strong(c) => inlines_job(c, &InlineStyle { bold: true, ..copy_style(base) }, pal, job, spell),
            Inline::Strike(c) => inlines_job(c, &InlineStyle { strike: true, ..copy_style(base) }, pal, job, spell),
            Inline::Sup(c) => inlines_job(c, &InlineStyle { size: base.size * 0.75, ..copy_style(base) }, pal, job, spell),
            Inline::Sub(c) => inlines_job(c, &InlineStyle { size: base.size * 0.75, ..copy_style(base) }, pal, job, spell),
            Inline::Math(m) => {
                let st = InlineStyle { italic: true, color: pal.accent, ..copy_style(base) };
                append(job, &math_pretty(m), &st);
            }
            Inline::FootnoteRef(id) => {
                let st = InlineStyle { size: base.size * 0.75, color: pal.accent, ..copy_style(base) };
                append(job, &format!("[{id}]"), &st);
            }
            Inline::Link { children, .. } => {
                inlines_job(children, &InlineStyle { color: pal.accent, underline: true, ..copy_style(base) }, pal, job, spell)
            }
            Inline::Image { alt, .. } => append(job, &format!("▦ {}", inlines_plain(alt)), base),
            Inline::SoftBreak => append(job, " ", base),
            Inline::HardBreak => append(job, "\n", base),
            Inline::Html(_) => {}
        }
    }
}
const fn rgb(r: u8, g: u8, b: u8) -> Color32 { Color32::from_rgb(r, g, b) }

/// 逐词渲染：保留原空白/标点，拼错的英文词标红下划线。
fn append_spell_checked(job: &mut LayoutJob, text: &str, base: &InlineStyle,
                        checker: &spell::SpellChecker) {
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            let wstart = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'\'') { i += 1; }
            if wstart > start { append(job, &text[start..wstart], base); }
            let word = &text[wstart..i];
            let bad = !checker.is_correct(word.trim_matches('\''));
            let st = InlineStyle { spell_bad: bad, ..copy_style(base) };
            append(job, word, &st);
            start = i;
        } else { i += 1; }
    }
    if start < text.len() { append(job, &text[start..], base); }
}

fn copy_style(s: &InlineStyle) -> InlineStyle {
    InlineStyle { size: s.size, bold: s.bold, italic: s.italic, color: s.color, mono: s.mono, strike: s.strike, underline: s.underline, spell_bad: false }
}
fn append(job: &mut LayoutJob, text: &str, st: &InlineStyle) {
    let family = if st.mono { FontFamily::Monospace } else { FontFamily::Proportional };
    job.append(text, 0.0, TextFormat {
        font_id: FontId::new(st.size, family),
        color: st.color,
        italics: st.italic,
        underline: if st.spell_bad { egui::Stroke::new(1.2_f32, rgb(220, 50, 50)) }
            else if st.underline { egui::Stroke::new(1.0, st.color) } else { egui::Stroke::NONE },
        strikethrough: if st.strike { egui::Stroke::new(1.0, st.color) } else { egui::Stroke::NONE },
        ..Default::default()
    });
    // egui 无粗体字重切换时用描边近似：LayoutJob 不支持，靠字号/颜色区分已足够；
    // 装了 CJK Bold 时在字体族里注册，strong 段落由调用方放大处理。
    let _ = st.bold;
}

impl App {
    fn code_colors(&self) -> CodeColors {
        let p = self.pal();
        if p.dark {
            CodeColors { plain: p.text, keyword: rgb(198,120,221), string: rgb(152,195,121),
                         comment: rgb(120,130,140), number: rgb(209,154,102), ty: rgb(229,192,123) }
        } else {
            CodeColors { plain: p.text, keyword: rgb(215,58,73), string: rgb(3,47,98),
                         comment: rgb(106,115,125), number: rgb(0,92,197), ty: rgb(111,66,193) }
        }
    }

    /// 渲染一个块（所见即所得视图）。返回是否被点击（进入块编辑）。
    fn render_block(&mut self, ui: &mut egui::Ui, block: &Block, base_dir: Option<&Path>) -> bool {
        let pal = self.pal();
        let fs = self.font_size;
        let base = InlineStyle { size: fs, bold: false, italic: false, color: pal.text, mono: false, strike: false, underline: false, spell_bad: false };
        let mut clicked = false;
        match block {
            Block::Heading { level, inlines } => {
                let size = fs * match level { 1 => 1.9, 2 => 1.55, 3 => 1.3, 4 => 1.15, _ => 1.05 };
                let mut job = LayoutJob::default();
                inlines_job(inlines, &InlineStyle { size, bold: true, color: pal.heading, ..copy_style(&base) }, pal, &mut job, if self.spell_enabled && !self.spell_no_underline { Some(&self.spell) } else { None });
                clicked = ui.add(egui::Label::new(job).sense(egui::Sense::click())).clicked();
                if *level <= 2 { ui.separator(); }
            }
            Block::Paragraph(inlines) => {
                // 段落内图片单独渲染
                let mut job = LayoutJob::default();
                inlines_job(inlines, &base, pal, &mut job, if self.spell_enabled && !self.spell_no_underline { Some(&self.spell) } else { None });
                clicked = ui.add(egui::Label::new(job).sense(egui::Sense::click()).wrap()).clicked();
                for i in inlines {
                    if let Inline::Image { dest, alt, .. } = i {
                        self.render_image(ui, dest, &inlines_plain(alt), base_dir);
                    }
                }
            }
            Block::CodeBlock { lang, code, .. } => {
                egui::Frame::none().fill(pal.code_bg).rounding(6.0)
                    .inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                        if let Some(l) = lang {
                            ui.label(RichText::new(l).small().color(pal.muted));
                        }
                        let job = highlight(code, lang.as_deref(),
                            FontId::new(fs * 0.88, FontFamily::Monospace), self.code_colors());
                        if self.show_line_numbers {
                            ui.horizontal_top(|ui| {
                                let nums: String = (1..=code.lines().count().max(1))
                                    .map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
                                ui.label(RichText::new(nums).monospace().size(fs * 0.88).color(pal.muted));
                                ui.add(egui::Label::new(job).wrap());
                            });
                        } else {
                            ui.add(egui::Label::new(job).wrap());
                        }
                    });
                clicked = ui.interact(ui.min_rect(), ui.id().with("code"), egui::Sense::click()).clicked();
            }
            Block::MathBlock(m) => {
                egui::Frame::none().fill(pal.code_bg).rounding(6.0)
                    .inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(math_pretty(m)).size(fs * 1.15).italics().color(pal.text));
                        });
                    });
            }
            Block::Diagram { kind, code } => {
                egui::Frame::none().fill(pal.code_bg).rounding(6.0)
                    .inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                        ui.label(RichText::new(kind).small().color(pal.muted));
                        if kind == "mermaid" && !draw_mermaid(ui, code, pal, fs) {
                            ui.label(RichText::new(code).monospace().size(fs * 0.88).color(pal.text));
                        } else if kind != "mermaid" {
                            ui.label(RichText::new(code).monospace().size(fs * 0.88).color(pal.text));
                        }
                    });
            }
            Block::BlockQuote(inner) => {
                ui.horizontal_top(|ui| {
                    ui.add_space(4.0);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(3.0, 24.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 1.0, pal.accent);
                    ui.vertical(|ui| {
                        for b in inner { self.render_block(ui, b, base_dir); }
                    });
                });
            }
            Block::GithubAlert { kind, children } => {
                let color = match kind.as_str() {
                    "WARNING" | "CAUTION" => rgb(210,153,34),
                    "IMPORTANT" => rgb(163,113,247),
                    "TIP" => rgb(63,185,80),
                    _ => pal.accent,
                };
                egui::Frame::none().fill(pal.panel).rounding(6.0)
                    .stroke(egui::Stroke::new(1.0, color))
                    .inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                        ui.label(RichText::new(kind).strong().color(color));
                        for b in children { self.render_block(ui, b, base_dir); }
                    });
            }
            Block::List { ordered, start, items } => {
                for (i, item) in items.iter().enumerate() {
                    ui.horizontal_top(|ui| {
                        if let Some(checked) = item.checked {
                            let mut c = checked;
                            ui.checkbox(&mut c, "");
                        } else if *ordered {
                            ui.label(RichText::new(format!("{}.", start + i as u64)).color(pal.muted));
                        } else {
                            ui.label(RichText::new("•").color(pal.muted));
                        }
                        ui.vertical(|ui| {
                            for b in &item.blocks { self.render_block(ui, b, base_dir); }
                        });
                    });
                }
            }
            Block::Table { head, rows, .. } => {
                egui::Grid::new(ui.id().with("tbl")).striped(true).show(ui, |ui| {
                    for cell in head {
                        let mut job = LayoutJob::default();
                        inlines_job(cell, &InlineStyle { bold: true, ..copy_style(&base) }, pal, &mut job, if self.spell_enabled && !self.spell_no_underline { Some(&self.spell) } else { None });
                        ui.add(egui::Label::new(job).wrap());
                    }
                    ui.end_row();
                    for row in rows {
                        for cell in row {
                            let mut job = LayoutJob::default();
                            inlines_job(cell, &base, pal, &mut job, if self.spell_enabled && !self.spell_no_underline { Some(&self.spell) } else { None });
                            ui.add(egui::Label::new(job).wrap());
                        }
                        ui.end_row();
                    }
                });
            }
            Block::Rule => { ui.separator(); }
            Block::Html(h) => {
                ui.label(RichText::new(h).monospace().small().color(pal.muted));
            }
        }
        clicked
    }

    fn render_image(&mut self, ui: &mut egui::Ui, dest: &str, alt: &str, base_dir: Option<&Path>) {
        let pal = self.pal();
        if dest.starts_with("http://") || dest.starts_with("https://") || dest.starts_with("data:") {
            ui.label(RichText::new(format!("▦ {alt} ({dest})")).color(pal.muted));
            return;
        }
        let path = base_dir.map(|d| d.join(dest)).unwrap_or_else(|| PathBuf::from(dest));
        let key = path.to_string_lossy().into_owned();
        if !self.textures.contains_key(&key) {
            let tex = image::open(&path).ok().map(|img| {
                let img = img.to_rgba8();
                let size = [img.width() as usize, img.height() as usize];
                let ci = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                ui.ctx().load_texture(&key, ci, egui::TextureOptions::LINEAR)
            });
            self.textures.insert(key.clone(), tex);
        }
        match self.textures.get(&key) {
            Some(Some(tex)) => {
                let max_w = ui.available_width().min(self.max_width);
                let size = tex.size_vec2();
                let scale = (max_w / size.x).min(1.0);
                ui.image((tex.id(), size * scale));
            }
            _ => { ui.label(RichText::new(format!("▦ {alt}")).color(pal.muted)); }
        }
    }
}

/// Mermaid flowchart 基础渲染：解析 A --> B / A[标签] -->|边| B，纵向排布画框+箭头。
/// 非 flowchart 返回 false，调用方回退代码占位。
fn draw_mermaid(ui: &mut egui::Ui, code: &str, pal: Palette, fs: f32) -> bool {
    let mut nodes: Vec<(String, String)> = vec![]; // id, label
    let mut edges: Vec<(String, String, String)> = vec![];
    let mut is_flow = false;
    let node = |nodes: &mut Vec<(String, String)>, tok: &str| -> String {
        let tok = tok.trim().trim_end_matches(';');
        let (id, label) = if let Some(open) = tok.find(['[', '(', '{']) {
            let close = tok.rfind([']', ')', '}']).unwrap_or(tok.len());
            (tok[..open].trim().to_string(), tok[open + 1..close].trim_matches('"').to_string())
        } else {
            (tok.to_string(), tok.to_string())
        };
        if !id.is_empty() && !nodes.iter().any(|(n, _)| n == &id) {
            nodes.push((id.clone(), label));
        } else if let Some(n) = nodes.iter_mut().find(|(n, _)| n == &id) {
            if n.1 == n.0 && label != id { n.1 = label; }
        }
        id
    };
    for line in code.lines() {
        let line = line.trim();
        if line.starts_with("graph") || line.starts_with("flowchart") { is_flow = true; continue; }
        if line.is_empty() || line.starts_with("%%") { continue; }
        for sep in ["-->", "---", "==>", "-.->"] {
            if let Some(pos) = line.find(sep) {
                let (l, r) = (&line[..pos], &line[pos + sep.len()..]);
                let (edge_label, r) = if let Some(r2) = r.trim().strip_prefix('|') {
                    match r2.find('|') {
                        Some(end) => (r2[..end].to_string(), &r2[end + 1..]),
                        None => (String::new(), r),
                    }
                } else { (String::new(), r) };
                let a = node(&mut nodes, l);
                let b = node(&mut nodes, r);
                if !a.is_empty() && !b.is_empty() { edges.push((a, b, edge_label)); }
                break;
            }
        }
    }
    if !is_flow || nodes.is_empty() { return false; }
    // 按拓扑层级纵向排：无入边为第 0 层
    let mut level: HashMap<String, usize> = nodes.iter().map(|(id, _)| (id.clone(), 0)).collect();
    for _ in 0..nodes.len() {
        for (a, b, _) in &edges {
            let la = level.get(a).copied().unwrap_or(0);
            let e = level.entry(b.clone()).or_insert(0);
            if *e <= la { *e = la + 1; }
        }
    }
    let max_level = level.values().max().copied().unwrap_or(0);
    let row_h = fs * 3.2;
    let width = ui.available_width().min(720.0);
    let height = row_h * (max_level as f32 + 1.0) + 16.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let mut centers: HashMap<String, egui::Pos2> = HashMap::new();
    for lv in 0..=max_level {
        let row: Vec<&(String, String)> = nodes.iter().filter(|(id, _)| level[id] == lv).collect();
        for (i, (id, label)) in row.iter().enumerate() {
            let cx = rect.left() + width * (i as f32 + 1.0) / (row.len() as f32 + 1.0);
            let cy = rect.top() + 8.0 + row_h * lv as f32 + row_h / 2.0;
            let bw = (label.chars().count() as f32 * fs * 0.75 + 28.0).min(width / row.len() as f32 - 12.0).max(64.0);
            let box_rect = egui::Rect::from_center_size(egui::pos2(cx, cy), egui::vec2(bw, fs * 1.9));
            painter.rect(box_rect, 6.0, pal.panel, egui::Stroke::new(1.2, pal.accent), egui::StrokeKind::Outside);
            painter.text(box_rect.center(), egui::Align2::CENTER_CENTER, label,
                FontId::new(fs * 0.9, FontFamily::Proportional), pal.text);
            centers.insert(id.clone(), box_rect.center());
        }
    }
    for (a, b, label) in &edges {
        if let (Some(&pa), Some(&pb)) = (centers.get(a), centers.get(b)) {
            let from = egui::pos2(pa.x, pa.y + fs * 0.95);
            let to = egui::pos2(pb.x, pb.y - fs * 0.95);
            painter.line_segment([from, to], egui::Stroke::new(1.2, pal.muted));
            painter.circle_filled(to, 3.0, pal.muted);
            if !label.is_empty() {
                painter.text((from + to.to_vec2()) / 2.0, egui::Align2::CENTER_CENTER, label,
                    FontId::new(fs * 0.75, FontFamily::Proportional), pal.muted);
            }
        }
    }
    true
}

// ---------- 文件树 ----------
fn list_dir(path: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|rd| rd.flatten().map(|e| e.path())
            .filter(|p| !p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(false))
            .collect())
        .unwrap_or_default();
    entries.sort_by_key(|p| (!p.is_dir(), p.file_name().map(|n| n.to_string_lossy().to_lowercase())));
    entries
}
fn is_markdown(p: &Path) -> bool {
    p.extension().map(|e| ["md", "markdown", "mdown", "txt"].contains(&e.to_string_lossy().to_lowercase().as_str()))
        .unwrap_or(false)
}
fn collect_md_files(root: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 || out.len() > 2000 { return; }
    for p in list_dir(root) {
        if p.is_dir() { collect_md_files(&p, out, depth + 1); }
        else if is_markdown(&p) { out.push(p); }
    }
}

impl App {
    fn file_tree(&mut self, ui: &mut egui::Ui, dir: &Path, depth: usize) {
        for path in list_dir(dir) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if path.is_dir() {
                let open = self.expanded.contains(&path);
                let resp = ui.horizontal(|ui| {
                    ui.add_space(depth as f32 * 14.0);
                    ui.selectable_label(false, format!("{} ▣ {}", if open { "▾" } else { "▸" }, name))
                }).inner;
                if resp.clicked() {
                    if open { self.expanded.remove(&path); } else { self.expanded.insert(path.clone()); }
                }
                if self.expanded.contains(&path) {
                    self.file_tree(ui, &path.clone(), depth + 1);
                }
            } else if is_markdown(&path) {
                let is_active = self.tabs.get(self.active)
                    .map(|t| t.path.as_deref() == Some(path.as_path())).unwrap_or(false);
                let resp = ui.horizontal(|ui| {
                    ui.add_space(depth as f32 * 14.0 + 14.0);
                    ui.selectable_label(is_active, format!("▤ {name}"))
                }).inner;
                if resp.clicked() { self.open_file(path.clone()); }
            }
        }
    }

    fn folder_search(&mut self) {
        self.folder_results.clear();
        let (Some(folder), q) = (self.folder.clone(), self.folder_query.clone()) else { return };
        if q.is_empty() { return; }
        let mut files = vec![];
        collect_md_files(&folder, &mut files, 0);
        for f in files {
            if let Ok(text) = std::fs::read_to_string(&f) {
                let re = search::compile(&q, self.search_options()).ok();
                for (i, line) in text.lines().enumerate() {
                    let hit = re.as_ref().map(|r| r.is_match(line)).unwrap_or(false);
                    if hit {
                        self.folder_results.push((f.clone(), i + 1, line.trim().chars().take(90).collect()));
                        if self.folder_results.len() >= 300 { return; }
                    }
                }
            }
        }
    }

    fn apply_block_edit(&mut self) {
        let Some(idx) = self.editing_block.take() else { return };
        let tab = &mut self.tabs[self.active];
        // 以块为单位重组：其余块经 AST 回导出，编辑块用用户输入的 Markdown
        let mut parts: Vec<String> = Vec::new();
        if let Some(fm) = &tab.doc.front_matter {
            let fence = match fm.style.as_str() { "+" => "+++", ";" => ";;;", _ => "---" };
            parts.push(format!("{fence}\n{}\n{fence}", fm.text));
        }
        for (i, b) in tab.doc.blocks.iter().enumerate() {
            if i == idx {
                parts.push(self.block_edit_text.trim_end().to_string());
            } else {
                let single = Document { blocks: vec![b.clone()], front_matter: None, footnotes: vec![] };
                parts.push(single.to_markdown().trim_end().to_string());
            }
        }
        for f in &tab.doc.footnotes {
            let inner = f.children.iter().map(block_plain).collect::<Vec<_>>().join(" ");
            parts.push(format!("[^{}]: {}", f.id, inner));
        }
        let src = parts.join("\n\n") + "\n";
        tab.set_source(src, true);
    }

    fn wrap_selection(&mut self, before: &str, after: &str) {
        // 源码模式/块编辑时包裹选中文本的简化版：作用于块编辑框或整篇末尾插入模板
        if self.editing_block.is_some() {
            self.block_edit_text = format!("{before}{}{after}", self.block_edit_text);
        } else {
            let tab = &mut self.tabs[self.active];
            let src = format!("{}\n{before}文本{after}\n", tab.source.trim_end());
            tab.set_source(src, true);
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frames += 1;
        if let Some(path) = self.screenshot_path.clone() {
            if self.frames == 30 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
            ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Screenshot { image, .. } = ev {
                        let [w, h] = image.size;
                        let mut buf = Vec::with_capacity(w * h * 4);
                        for px in &image.pixels { buf.extend_from_slice(&px.to_array()); }
                        if let Some(img) = image::RgbaImage::from_raw(w as u32, h as u32, buf) {
                            let _ = img.save(&path);
                        }
                        std::process::exit(0);
                    }
                }
            });
            ctx.request_repaint();
        }
        self.poll_watcher(ctx);
        if self.follow_system_theme {
            let dark = ctx.system_theme() == Some(egui::Theme::Dark);
            self.theme_idx = if dark { self.dark_theme_idx } else { self.light_theme_idx };
        }
        self.persist_prefs();
        let pal = self.pal();
        let s = strings(self.lang);
        // 主题
        let mut visuals = if pal.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        visuals.panel_fill = pal.panel;
        visuals.window_fill = pal.bg;
        visuals.extreme_bg_color = pal.code_bg;
        visuals.override_text_color = Some(pal.text);
        visuals.hyperlink_color = pal.accent;
        visuals.selection.bg_fill = pal.selection;
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, pal.border);
        ctx.set_visuals(visuals);
        ctx.set_pixels_per_point(1.0);

        // 自动保存
        if self.auto_save && self.last_autosave.elapsed() > Duration::from_secs(5) {
            self.last_autosave = Instant::now();
            if self.tabs[self.active].dirty && self.tabs[self.active].path.is_some() {
                self.save_active();
            }
        }

        // 快捷键
        let (ctrl_s, ctrl_f, ctrl_p, ctrl_n, ctrl_o, ctrl_z, ctrl_y) = ctx.input(|i| {
            let m = i.modifiers;
            (m.ctrl && i.key_pressed(egui::Key::S), m.ctrl && i.key_pressed(egui::Key::F),
             m.ctrl && i.key_pressed(egui::Key::P), m.ctrl && i.key_pressed(egui::Key::N),
             m.ctrl && i.key_pressed(egui::Key::O), m.ctrl && i.key_pressed(egui::Key::Z),
             m.ctrl && i.key_pressed(egui::Key::Y))
        });
        if ctrl_s { self.save_active(); }
        if ctrl_f { self.show_find = !self.show_find; }
        if ctrl_p { self.command_open = !self.command_open; }
        if ctrl_n { self.tabs.push(Tab::new(None, String::new())); self.active = self.tabs.len() - 1; }
        if ctrl_o {
            if let Some(p) = rfd::FileDialog::new().add_filter("Markdown", &["md", "markdown", "txt"]).pick_file() {
                self.open_file(p);
            }
        }
        if ctrl_z {
            let tab = &mut self.tabs[self.active];
            if let Some(prev) = tab.undo.pop() {
                tab.redo.push(tab.source.clone());
                tab.doc = reader_core::parse(&prev);
                tab.source = prev;
                tab.dirty = true;
            }
        }
        if ctrl_y {
            let tab = &mut self.tabs[self.active];
            if let Some(next) = tab.redo.pop() {
                tab.undo.push(tab.source.clone());
                tab.doc = reader_core::parse(&next);
                tab.source = next;
                tab.dirty = true;
            }
        }

        // 顶栏菜单
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.menu_button(s.file, |ui| {
                    if ui.button(s.new_tab).clicked() {
                        self.tabs.push(Tab::new(None, String::new()));
                        self.active = self.tabs.len() - 1;
                        ui.close();
                    }
                    if ui.button(s.open_file).clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Markdown", &["md", "markdown", "txt"]).pick_file() {
                            self.open_file(p);
                        }
                        ui.close();
                    }
                    if ui.button(s.open_folder).clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() { self.open_folder(p); }
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(s.save).clicked() { self.save_active(); ui.close(); }
                    if ui.button(s.save_as).clicked() {
                        self.tabs[self.active].path = None;
                        self.save_active();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(s.export_html).clicked() { self.export(false); ui.close(); }
                    if ui.button(s.export_pdf).clicked() { self.export(true); ui.close(); }
                    if self.show_pandoc {
                        ui.menu_button(s.pandoc_convert, |ui| {
                            match self.pandoc_info() {
                                Some((_, version)) => {
                                    ui.label(RichText::new(version).small().color(pal.muted));
                                    ui.separator();
                                    for f in pandoc::FORMATS {
                                        if ui.button(f.label).clicked() {
                                            self.export_pandoc(f);
                                            ui.close();
                                        }
                                    }
                                }
                                None => {
                                    ui.label(s.pandoc_not_found);
                                    if ui.button(s.preferences).clicked() {
                                        self.show_settings = true;
                                        ui.close();
                                    }
                                }
                            }
                        });
                    }
                    if ui.button("WebView 真渲染编辑（KaTeX/Mermaid）").clicked() {
                        let tab = &self.tabs[self.active];
                        let title = tab.doc.title().unwrap_or_else(|| "untitled".into());
                        match web::open_editor(&tab.doc, &title) {
                            Ok(p) => self.status = format!("WebView 页面 {}", p.display()),
                            Err(e) => self.status = format!("{e}"),
                        }
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(s.preferences).clicked() { self.show_settings = true; ui.close(); }
                    if !self.recent.is_empty() {
                        ui.separator();
                        ui.label(s.recent);
                        for p in self.recent.clone() {
                            if ui.button(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).clicked() {
                                self.open_file(p);
                                ui.close();
                            }
                        }
                    }
                });
                ui.menu_button(s.edit, |ui| {
                    if ui.button(s.spell_panel).clicked() { self.show_spell_panel = true; ui.close(); }
                    if ui.button(s.find).clicked() { self.show_find = true; ui.close(); }
                    if ui.button(s.find_in_folder).clicked() {
                        self.show_sidebar = true; self.side_tab = SideTab::Search; ui.close();
                    }
                });
                ui.menu_button(s.format, |ui| {
                    if ui.button(s.bold).clicked() { self.wrap_selection("**", "**"); ui.close(); }
                    if ui.button(s.italic).clicked() { self.wrap_selection("*", "*"); ui.close(); }
                    if ui.button(s.strike).clicked() { self.wrap_selection("~~", "~~"); ui.close(); }
                    if ui.button(s.inline_code).clicked() { self.wrap_selection("`", "`"); ui.close(); }
                    if ui.button(s.heading).clicked() { self.wrap_selection("## ", ""); ui.close(); }
                    if ui.button(s.quote).clicked() { self.wrap_selection("> ", ""); ui.close(); }
                });
                ui.menu_button(s.view, |ui| {
                    ui.checkbox(&mut self.show_sidebar, s.sidebar);
                    let mut src = self.mode == Mode::Source;
                    if ui.checkbox(&mut src, s.source_mode).changed() {
                        self.mode = if src { Mode::Source } else { Mode::Wysiwyg };
                    }
                    ui.checkbox(&mut self.typewriter, s.typewriter);
                    ui.checkbox(&mut self.focus_mode, s.focus);
                    if ui.button(s.zoom_in).clicked() { self.font_size = (self.font_size + 1.0).min(28.0); }
                    if ui.button(s.zoom_out).clicked() { self.font_size = (self.font_size - 1.0).max(11.0); }
                });
                ui.menu_button(s.theme, |ui| {
                    ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
                        for dark in [false, true] {
                            ui.label(RichText::new(if dark { s.dark } else { s.light })
                                .small().color(pal.muted));
                            for (i, t) in THEMES.iter().enumerate().filter(|(_, t)| t.dark == dark) {
                                if ui.selectable_label(self.theme_idx == i, t.name).clicked() {
                                    self.theme_idx = i;
                                    self.follow_system_theme = false;
                                    if dark { self.dark_theme_idx = i; }
                                    else { self.light_theme_idx = i; }
                                    ui.close();
                                }
                            }
                        }
                    });
                });
                ui.separator();
                ui.label(RichText::new("MarkText Reader").strong().color(pal.accent));
                if !self.status.is_empty() {
                    ui.label(RichText::new(&self.status).small().color(pal.muted));
                }
            });
            // 标签栏
            ui.horizontal(|ui| {
                let mut close: Option<usize> = None;
                for i in 0..self.tabs.len() {
                    let title = self.tabs[i].title(s.untitled);
                    let label = if self.tabs[i].dirty { format!("● {title}") } else { title };
                    if ui.selectable_label(self.active == i, label).clicked() {
                        self.active = i;
                        self.editing_block = None;
                    }
                    if ui.small_button("✕").on_hover_text(s.close_tab).clicked() { close = Some(i); }
                }
                if ui.small_button("+").clicked() {
                    self.tabs.push(Tab::new(None, String::new()));
                    self.active = self.tabs.len() - 1;
                }
                if let Some(i) = close {
                    if self.tabs.len() > 1 {
                        self.tabs.remove(i);
                        self.active = self.active.min(self.tabs.len() - 1);
                    }
                }
            });
        });

        // 状态栏：字数统计（原版 menu.counter）
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            let tab = &self.tabs[self.active];
            ui.horizontal(|ui| {
                ui.label(format!("{} {}", s.words, tab.doc.word_count()));
                ui.separator();
                ui.label(format!("{} {}", s.characters, tab.source.chars().filter(|c| !c.is_whitespace()).count()));
                ui.separator();
                ui.label(format!("{} {}", s.paragraphs, tab.doc.blocks.len()));
                ui.separator();
                ui.label(if self.mode == Mode::Source { s.source_mode } else { s.reading });
                if self.spell_enabled {
                    let hash = source_hash(&tab.source);
                    if self.spell_cache.as_ref().map(|(h, _)| *h) != Some(hash) {
                        let found = self.spell.check_text(&tab.source);
                        self.spell_cache = Some((hash, found));
                    }
                    let bad: usize = self.spell_cache.as_ref().unwrap().1
                        .iter().map(|(_, n)| n).sum();
                    ui.separator();
                    let label = format!("{}: {bad}", s.spell_panel);
                    if ui.selectable_label(false,
                        RichText::new(label).color(if bad > 0 { rgb(220, 50, 50) } else { pal.muted }))
                        .clicked() {
                        self.show_spell_panel = true;
                    }
                }
                ui.label(RichText::new(s.click_to_edit).small().color(pal.muted));
                if let Some(p) = &tab.path {
                    ui.separator();
                    ui.label(RichText::new(p.to_string_lossy()).small().color(pal.muted));
                }
            });
        });

        // 磁盘变更提示
        if self.tabs[self.active].changed_on_disk {
            let name = self.tabs[self.active].title(s.untitled);
            egui::Window::new(&name).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label(format!("“{name}” {}", s.changed_on_disk));
                ui.horizontal(|ui| {
                    if ui.button(s.reload).clicked() {
                        let tab = &mut self.tabs[self.active];
                        if let Some(p) = tab.path.clone() {
                            if let Ok(src) = std::fs::read_to_string(&p) {
                                tab.doc = reader_core::parse(&src);
                                tab.source = src;
                                tab.dirty = false;
                                tab.disk_mtime = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok());
                            }
                        }
                        tab.changed_on_disk = false;
                    }
                    if ui.button(s.keep_mine).clicked() {
                        self.tabs[self.active].changed_on_disk = false;
                    }
                });
            });
        }

        // 设置窗（偏好设置；所有变更经 persist_prefs 防抖落盘）
        if self.show_settings {
            let mut open = true;
            egui::Window::new(s.preferences).open(&mut open)
                .default_width(420.0).show(ctx, |ui| {
                ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(s.language);
                    if ui.selectable_label(self.lang == Lang::Zh, "简体中文").clicked() { self.lang = Lang::Zh; }
                    if ui.selectable_label(self.lang == Lang::En, "English").clicked() { self.lang = Lang::En; }
                });
                ui.add(egui::Slider::new(&mut self.font_size, 11.0..=28.0).text(s.font_size));
                ui.add(egui::Slider::new(&mut self.line_height, 1.1..=2.2).text(s.line_height));
                ui.add(egui::Slider::new(&mut self.max_width, 520.0..=1400.0).text(s.max_width));
                ui.checkbox(&mut self.auto_save, s.auto_save);
                ui.checkbox(&mut self.show_line_numbers, s.show_line_numbers);
                ui.separator();
                // 主题：当前 + 跟随系统时的浅/深两套（原版 followSystemTheme 等）
                let theme_combo = |ui: &mut egui::Ui, id: &str, label: &str,
                                   idx: &mut usize, dark: Option<bool>| {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        egui::ComboBox::from_id_salt(id)
                            .selected_text(THEMES[*idx].name)
                            .show_ui(ui, |ui| {
                                ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                    for (i, t) in THEMES.iter().enumerate()
                                        .filter(|(_, t)| dark.map(|d| t.dark == d).unwrap_or(true)) {
                                        ui.selectable_value(idx, i,
                                            format!("{} ({})", t.name,
                                                if t.dark { s.dark } else { s.light }));
                                    }
                                });
                            });
                    });
                };
                theme_combo(ui, "theme", s.theme, &mut self.theme_idx, None);
                ui.checkbox(&mut self.follow_system_theme, s.follow_system);
                if self.follow_system_theme {
                    theme_combo(ui, "light-theme", s.light_theme,
                        &mut self.light_theme_idx, Some(false));
                    theme_combo(ui, "dark-theme", s.dark_theme,
                        &mut self.dark_theme_idx, Some(true));
                }
                ui.separator();
                // 拼写检查（原版 spellcheckerEnabled/NoUnderline/Language）
                ui.checkbox(&mut self.spell_enabled, s.spellcheck);
                if self.spell_enabled {
                    ui.checkbox(&mut self.spell_no_underline, s.spell_no_underline);
                    ui.horizontal(|ui| {
                        ui.label(format!("{}: {}", s.custom_dict,
                            self.spell.custom_words().len()));
                        if ui.button(s.spell_panel).clicked() { self.show_spell_panel = true; }
                    });
                }
                ui.separator();
                // Pandoc（原版 showPandocConvert + 路径检测）
                ui.checkbox(&mut self.show_pandoc, s.show_pandoc);
                ui.label(s.pandoc_path);
                if ui.text_edit_singleline(&mut self.pandoc_path).changed() {
                    self.pandoc_detected = None;
                }
                ui.horizontal(|ui| {
                    match self.pandoc_info() {
                        Some((exe, version)) => {
                            ui.label(RichText::new(format!("{version} · {}", exe.display()))
                                .small().color(pal.muted));
                        }
                        None => { ui.label(RichText::new(s.pandoc_not_found)
                            .small().color(rgb(220, 50, 50))); }
                    }
                    if ui.button(s.pandoc_recheck).clicked() { self.pandoc_detected = None; }
                });
                });
            });
            self.show_settings = open;
        }

        // 拼写检查面板：拼错词 + 建议（点击替换全文）+ 加入自定义词典
        if self.show_spell_panel {
            let mut open = true;
            let hash = source_hash(&self.tabs[self.active].source);
            if self.spell_cache.as_ref().map(|(h, _)| *h) != Some(hash) {
                let found = self.spell.check_text(&self.tabs[self.active].source.clone());
                self.spell_cache = Some((hash, found));
            }
            let misspellings = self.spell_cache.as_ref().unwrap().1.clone();
            let mut fix: Option<(String, String)> = None;
            let mut learn: Option<String> = None;
            egui::Window::new(s.spell_panel).open(&mut open)
                .default_width(460.0).show(ctx, |ui| {
                if misspellings.is_empty() {
                    ui.label(s.no_misspellings);
                }
                ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    for (word, count) in &misspellings {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format!("{word} ×{count}"))
                                .color(rgb(220, 50, 50)));
                            for sug in self.spell.suggestions(word) {
                                if ui.small_button(&sug).clicked() {
                                    fix = Some((word.clone(), sug));
                                }
                            }
                            if ui.small_button(s.add_to_dict).clicked() {
                                learn = Some(word.clone());
                            }
                        });
                    }
                });
            });
            if let Some((word, sug)) = fix {
                let opts = search::SearchOptions {
                    regex: false, case_sensitive: false, whole_word: true };
                let tab = &mut self.tabs[self.active];
                if let Ok((src, _)) = search::replace_all(&tab.source, &word, &sug, opts) {
                    tab.set_source(src, true);
                }
                self.spell_cache = None;
            }
            if let Some(word) = learn {
                self.spell.add_custom(&word);
                spell::save_custom_dictionary(self.spell.custom_words());
                self.spell_cache = None;
            }
            self.show_spell_panel = open;
        }

        // 命令面板（Ctrl+P）：命令 + 文件快速打开
        if self.command_open {
            let mut open = true;
            let mut chosen: Option<PathBuf> = None;
            egui::Window::new("⌘").open(&mut open).anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
                .default_width(520.0).show(ctx, |ui| {
                    ui.text_edit_singleline(&mut self.command_text);
                    ui.label(RichText::new(s.command_ph).small().color(pal.muted));
                    let q = self.command_text.to_lowercase();
                    let mut files = vec![];
                    if let Some(f) = &self.folder { collect_md_files(f, &mut files, 0); }
                    files.extend(self.recent.clone());
                    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for f in files.iter().filter(|f| q.is_empty()
                            || f.to_string_lossy().to_lowercase().contains(&q)).take(30) {
                            if ui.selectable_label(false, f.to_string_lossy()).clicked() {
                                chosen = Some(f.clone());
                            }
                        }
                    });
                });
            if let Some(f) = chosen { self.open_file(f); open = false; }
            self.command_open = open;
        }

        // 侧栏
        if self.show_sidebar && !self.focus_mode {
            egui::SidePanel::left("sidebar").default_width(260.0).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.selectable_label(self.side_tab == SideTab::Files, format!("▣ {}", s.files)).clicked() {
                        self.side_tab = SideTab::Files;
                    }
                    if ui.selectable_label(self.side_tab == SideTab::Search, format!("⌕ {}", s.search)).clicked() {
                        self.side_tab = SideTab::Search;
                    }
                    if ui.selectable_label(self.side_tab == SideTab::Toc, format!("☰ {}", s.toc)).clicked() {
                        self.side_tab = SideTab::Toc;
                    }
                    if ui.small_button("⚙").on_hover_text(s.settings).clicked() { self.show_settings = true; }
                });
                ui.separator();
                match self.side_tab {
                    SideTab::Files => {
                        ui.label(RichText::new(s.opened_files).strong());
                        for i in 0..self.tabs.len() {
                            let t = self.tabs[i].title(s.untitled);
                            if ui.selectable_label(self.active == i, t).clicked() { self.active = i; }
                        }
                        ui.separator();
                        if let Some(folder) = self.folder.clone() {
                            ui.label(RichText::new(folder.file_name()
                                .map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).strong());
                            ScrollArea::vertical().show(ui, |ui| {
                                self.file_tree(ui, &folder, 0);
                            });
                        } else {
                            ui.label(s.no_folder);
                            if ui.button(s.open_folder).clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_folder() { self.open_folder(p); }
                            }
                        }
                    }
                    SideTab::Search => {
                        ui.label(s.find_in_folder);
                        let resp = ui.text_edit_singleline(&mut self.folder_query);
                        ui.checkbox(&mut self.case_sensitive, s.case_sensitive);
                        if resp.changed() || ui.button(s.search).clicked() { self.folder_search(); }
                        ui.separator();
                        if self.folder.is_none() { ui.label(s.no_folder); }
                        else if self.folder_results.is_empty() { ui.label(s.no_results); }
                        let results = self.folder_results.clone();
                        ScrollArea::vertical().show(ui, |ui| {
                            for (path, line, text) in &results {
                                let label = format!("{}:{}\n{}", path.file_name()
                                    .map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), line, text);
                                if ui.selectable_label(false, label).clicked() {
                                    self.open_file(path.clone());
                                }
                            }
                        });
                    }
                    SideTab::Toc => {
                        let toc = self.tabs[self.active].doc.toc();
                        if toc.is_empty() { ui.label(s.no_heading); }
                        ScrollArea::vertical().show(ui, |ui| {
                            for entry in &toc {
                                let indent = (entry.level.saturating_sub(1)) as f32 * 14.0;
                                let resp = ui.horizontal(|ui| {
                                    ui.add_space(indent);
                                    ui.selectable_label(false, &entry.title)
                                }).inner;
                                if resp.clicked() {
                                    self.tabs[self.active].scroll_to_block = Some(entry.block_index);
                                }
                            }
                        });
                    }
                }
            });
        }

        // 查找替换条（普通/正则，区分大小写，全词；正则替换支持 $1 捕获组）
        if self.show_find {
            egui::TopBottomPanel::top("findbar").show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(s.find);
                    ui.text_edit_singleline(&mut self.find_text);
                    ui.label(s.replace);
                    ui.text_edit_singleline(&mut self.replace_text);
                    ui.checkbox(&mut self.case_sensitive, s.case_sensitive);
                    ui.checkbox(&mut self.search_whole_word, s.whole_word);
                    ui.checkbox(&mut self.search_regex, s.regex);
                    let opts = self.search_options();
                    match search::count(&self.tabs[self.active].source,
                                        &self.find_text, opts) {
                        Ok(count) => { ui.label(format!("{count}")); }
                        Err(e) => {
                            ui.label(RichText::new(format!("⚠ {}", e.lines().next().unwrap_or("")))
                                .small().color(rgb(220, 50, 50)));
                        }
                    }
                    if ui.button(s.replace_one).clicked() && !self.find_text.is_empty() {
                        let tab = &mut self.tabs[self.active];
                        match search::replace_first(&tab.source, &self.find_text,
                                                    &self.replace_text, opts) {
                            Ok((src, n)) if n > 0 => tab.set_source(src, true),
                            Ok(_) => {}
                            Err(e) => self.status = e.lines().next().unwrap_or("").to_string(),
                        }
                    }
                    if ui.button(s.replace_all).clicked() && !self.find_text.is_empty() {
                        let tab = &mut self.tabs[self.active];
                        match search::replace_all(&tab.source, &self.find_text,
                                                  &self.replace_text, opts) {
                            Ok((src, n)) if n > 0 => {
                                tab.set_source(src, true);
                                self.status = format!("{n}");
                            }
                            Ok(_) => {}
                            Err(e) => self.status = e.lines().next().unwrap_or("").to_string(),
                        }
                    }
                    if self.search_regex {
                        ui.label(RichText::new("$1").small().color(pal.muted));
                    }
                    if ui.button("✕").clicked() { self.show_find = false; }
                });
            });
        }

        // 主区
        egui::CentralPanel::default().show(ctx, |ui| {
            let base_dir = self.tabs[self.active].path.as_ref()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()));
            if self.mode == Mode::Source {
                // 源码模式（原版 CodeMirror 对应物）：等宽编辑 + 行号
                let mut src = self.tabs[self.active].source.clone();
                ScrollArea::vertical().show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        if self.show_line_numbers {
                            let nums: String = (1..=src.lines().count().max(1))
                                .map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
                            ui.label(RichText::new(nums).monospace().size(self.font_size * 0.9).color(pal.muted));
                        }
                        let resp = ui.add(egui::TextEdit::multiline(&mut src)
                            .font(FontId::new(self.font_size * 0.95, FontFamily::Monospace))
                            .desired_width(f32::INFINITY).desired_rows(40));
                        if resp.changed() {
                            self.tabs[self.active].set_source(src, false);
                        }
                    });
                });
                return;
            }
            // 所见即所得：渲染块，点击块进入块编辑；专注模式只亮当前块；
            // 打字机模式给上下留白让当前块居中。
            let blocks = self.tabs[self.active].doc.blocks.clone();
            let scroll_target = self.tabs[self.active].scroll_to_block.take();
            let editing = self.editing_block;
            ScrollArea::vertical().show(ui, |ui| {
                let avail = ui.available_width();
                let content_w = avail.min(self.max_width);
                let pad = ((avail - content_w) / 2.0).max(0.0);
                if self.typewriter { ui.add_space(ui.available_height() * 0.35); }
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width(content_w);
                        for (i, block) in blocks.iter().enumerate() {
                            if Some(i) == scroll_target {
                                ui.scroll_to_cursor(Some(egui::Align::TOP));
                            }
                            if editing == Some(i) {
                                ui.label(RichText::new(s.editing_block).small().color(pal.accent));
                                ui.add(egui::TextEdit::multiline(&mut self.block_edit_text)
                                    .font(FontId::new(self.font_size * 0.95, FontFamily::Monospace))
                                    .desired_width(f32::INFINITY));
                                ui.horizontal(|ui| {
                                    if ui.button(s.apply).clicked() { self.apply_block_edit(); }
                                    if ui.button(s.cancel).clicked() { self.editing_block = None; }
                                });
                            } else {
                                let dim = self.focus_mode && editing.is_some();
                                if dim { ui.set_opacity(0.35); }
                                let clicked = self.render_block(ui, block, base_dir.as_deref());
                                if dim { ui.set_opacity(1.0); }
                                if clicked {
                                    let single = Document { blocks: vec![block.clone()],
                                        front_matter: None, footnotes: vec![] };
                                    self.block_edit_text = single.to_markdown().trim_end().to_string();
                                    self.editing_block = Some(i);
                                }
                            }
                            ui.add_space(self.font_size * (self.line_height - 1.0) * 0.6);
                        }
                        // 脚注区
                        let footnotes = self.tabs[self.active].doc.footnotes.clone();
                        if !footnotes.is_empty() {
                            ui.separator();
                            for f in &footnotes {
                                ui.horizontal_top(|ui| {
                                    ui.label(RichText::new(format!("[{}]", f.id)).color(pal.accent));
                                    ui.vertical(|ui| {
                                        for b in &f.children { self.render_block(ui, b, base_dir.as_deref()); }
                                    });
                                });
                            }
                        }
                        if self.typewriter { ui.add_space(400.0); }
                    });
                });
            });
        });
    }
}

fn source_hash(src: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    src.hash(&mut h);
    h.finish()
}

fn install_cjk_font(ctx: &egui::Context) {
    let candidates = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("cjk".into(),
                egui::FontData::from_owned(bytes).into());
            fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "cjk".into());
            fonts.families.entry(FontFamily::Monospace).or_default().push("cjk".into());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a.as_str()) == Some("--list-themes") {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        for t in THEMES {
            let _ = writeln!(out, "{}\t{}\t{}", t.id, t.name,
                if t.dark { "dark" } else { "light" });
        }
        let _ = writeln!(out, "total: {}", THEMES.len());
        return Ok(());
    }
    if args.first().map(|a| a.as_str()) == Some("--check-pandoc") {
        let pref = prefs::Preferences::load();
        match pandoc::detect(&pref.pandoc_path) {
            Some(exe) => println!("{} ({})",
                pandoc::version(&exe).unwrap_or_default(), exe.display()),
            None => { println!("pandoc not found"); std::process::exit(1); }
        }
        return Ok(());
    }
    // 无头 Pandoc 导出：--pandoc-export <in.md> <out> [docx|odt|epub|...]
    if args.len() >= 3 && args[0] == "--pandoc-export" {
        let input = PathBuf::from(&args[1]);
        let output = PathBuf::from(&args[2]);
        let fmt_id = args.get(3).map(|s| s.as_str())
            .or_else(|| output.extension().and_then(|e| e.to_str()))
            .unwrap_or("docx");
        let Some(format) = pandoc::format_by_id(fmt_id) else {
            eprintln!("未知格式 {fmt_id}，可选: {}",
                pandoc::FORMATS.iter().map(|f| f.id).collect::<Vec<_>>().join(" "));
            std::process::exit(2);
        };
        let pref = prefs::Preferences::load();
        let Some(exe) = pandoc::detect(&pref.pandoc_path) else {
            eprintln!("未检测到 Pandoc，请先安装（https://pandoc.org/installing.html）");
            std::process::exit(1);
        };
        let src = std::fs::read_to_string(&input).expect("read input");
        let doc = reader_core::parse(&src);
        let title = doc.title();
        match pandoc::export(&exe, &src, &output, format, &pandoc::ExportOptions {
            resource_dir: input.parent(),
            title: title.as_deref(),
            language: Some("zh-CN"),
        }) {
            Ok(w) => {
                if !w.is_empty() { eprintln!("pandoc: {w}"); }
                println!("{}", output.display());
            }
            Err(e) => { eprintln!("pandoc 导出失败: {e}"); std::process::exit(1); }
        }
        return Ok(());
    }
    // 无头导出 WebView 页面：--web-export <in.md> <out-dir>
    if args.len() >= 3 && args[0] == "--web-export" {
        let src = std::fs::read_to_string(&args[1]).expect("read input");
        let doc = reader_core::parse(&src);
        let title = doc.title().unwrap_or_else(|| "untitled".into());
        let page = web::write_editor(&doc, &title, Path::new(&args[2])).expect("write web editor");
        println!("{}", page.display());
        return Ok(());
    }
    let mut screenshot = None;
    let mut paths = vec![];
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--screenshot" && i + 1 < args.len() {
            screenshot = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            paths.push(PathBuf::from(&args[i]));
            i += 1;
        }
    }
    if paths.is_empty() {
        let sample = PathBuf::from("examples/sample.md");
        if sample.exists() { paths.push(sample); }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 840.0])
            .with_title("MarkText Reader"),
        ..Default::default()
    };
    eframe::run_native("MarkText Reader", options, Box::new(move |cc| {
        install_cjk_font(&cc.egui_ctx);
        Ok(Box::new(App::new(paths, screenshot)))
    }))
}
