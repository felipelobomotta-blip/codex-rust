use codex_rust::platform;
use egui::{
    text::LayoutJob, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, RichText, Stroke,
    TextFormat, Ui,
};

#[derive(Clone, Copy)]
pub struct ThemePalette {
    pub dark: bool,
    pub bg_sidebar: Color32,
    pub bg_main: Color32,
    pub bg_surface: Color32,
    pub bg_surface_hover: Color32,
    pub bg_row_hover: Color32,
    pub bg_row_active: Color32,
    pub bg_popover: Color32,
    pub bg_code_header: Color32,
    pub bg_code: Color32,
    pub bg_inline_code: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub btn_primary_bg: Color32,
    pub btn_primary_fg: Color32,
    pub accent: Color32,
    pub blue: Color32,
    pub amber: Color32,
    pub red: Color32,
}

impl ThemePalette {
    pub fn dark() -> Self {
        Self {
            dark: true,
            bg_sidebar: Color32::from_rgb(24, 24, 24),
            bg_main: Color32::from_rgb(33, 33, 33),
            bg_surface: Color32::from_rgb(48, 48, 48),
            bg_surface_hover: Color32::from_rgb(58, 58, 58),
            bg_row_hover: Color32::from_rgb(38, 38, 38),
            bg_row_active: Color32::from_rgb(42, 42, 42),
            bg_popover: Color32::from_rgb(47, 47, 47),
            bg_code_header: Color32::from_rgb(47, 47, 47),
            bg_code: Color32::from_rgb(13, 13, 13),
            bg_inline_code: Color32::from_rgb(52, 52, 52),
            border: Color32::from_rgba_unmultiplied(255, 255, 255, 22),
            border_strong: Color32::from_rgba_unmultiplied(255, 255, 255, 42),
            text_primary: Color32::from_rgb(236, 236, 236),
            text_secondary: Color32::from_rgb(180, 180, 180),
            text_muted: Color32::from_rgb(142, 142, 142),
            btn_primary_bg: Color32::from_rgb(255, 255, 255),
            btn_primary_fg: Color32::from_rgb(13, 13, 13),
            accent: Color32::from_rgb(16, 163, 127),
            blue: Color32::from_rgb(96, 165, 250),
            amber: Color32::from_rgb(245, 158, 11),
            red: Color32::from_rgb(239, 68, 68),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            bg_sidebar: Color32::from_rgb(249, 249, 249),
            bg_main: Color32::from_rgb(255, 255, 255),
            bg_surface: Color32::from_rgb(244, 244, 244),
            bg_surface_hover: Color32::from_rgb(234, 234, 234),
            bg_row_hover: Color32::from_rgb(240, 240, 240),
            bg_row_active: Color32::from_rgb(232, 232, 232),
            bg_popover: Color32::from_rgb(255, 255, 255),
            bg_code_header: Color32::from_rgb(236, 236, 236),
            bg_code: Color32::from_rgb(247, 247, 248),
            bg_inline_code: Color32::from_rgb(236, 236, 236),
            border: Color32::from_rgba_unmultiplied(0, 0, 0, 24),
            border_strong: Color32::from_rgba_unmultiplied(0, 0, 0, 46),
            text_primary: Color32::from_rgb(13, 13, 13),
            text_secondary: Color32::from_rgb(93, 93, 93),
            text_muted: Color32::from_rgb(140, 140, 140),
            btn_primary_bg: Color32::from_rgb(13, 13, 13),
            btn_primary_fg: Color32::from_rgb(255, 255, 255),
            accent: Color32::from_rgb(16, 163, 127),
            blue: Color32::from_rgb(37, 99, 235),
            amber: Color32::from_rgb(217, 119, 6),
            red: Color32::from_rgb(220, 38, 38),
        }
    }
}

use std::sync::Arc;

/// Caches a shaped `Arc<egui::Galley>` keyed by quantized wrap width so unchanged
/// Markdown blocks do zero text cloning AND zero glyph shaping on steady-state frames.
#[derive(Clone)]
pub struct CachedBlockJob {
    job: LayoutJob,
    galley: Option<(u32, Arc<egui::Galley>)>,
}

impl CachedBlockJob {
    fn new(job: LayoutJob) -> Self {
        Self { job, galley: None }
    }

    fn get_or_layout(&mut self, ui: &Ui, wrap_width: f32) -> Arc<egui::Galley> {
        let w_key = if wrap_width.is_finite() {
            wrap_width.max(48.0).round() as u32
        } else {
            u32::MAX
        };
        if let Some((cached_w, ref g)) = self.galley {
            if cached_w == w_key {
                return Arc::clone(g);
            }
        }
        let mut j = self.job.clone();
        j.wrap.max_width = wrap_width;
        let g = ui.fonts(|f| f.layout_job(j));
        self.galley = Some((w_key, Arc::clone(&g)));
        g
    }
}

/// Pre-parsed, theme-bound Markdown representation cached per item so egui never
/// reparses, re-highlights, reshapes, or copies text buffers for unchanged messages.
#[derive(Clone)]
pub struct ParsedMarkdown {
    pub blocks: Vec<MdBlock>,
}

#[derive(Clone)]
pub struct MdLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone)]
pub enum MdBlock {
    Spacer(f32),
    Rule,
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        job: CachedBlockJob,
        links: Vec<MdLink>,
    },
    Blockquote {
        job: CachedBlockJob,
        links: Vec<MdLink>,
    },
    Bullet {
        indent: f32,
        job: CachedBlockJob,
        links: Vec<MdLink>,
    },
    Numbered {
        num: String,
        job: CachedBlockJob,
        links: Vec<MdLink>,
    },
    Code {
        lang: String,
        raw_code: String,
        job: CachedBlockJob,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<(CachedBlockJob, bool)>>,
    },
}

/// Parses Markdown text into a cached list of pre-built `LayoutJob` blocks in O(n) time.
pub fn parse_markdown(text: &str, pal: &ThemePalette) -> ParsedMarkdown {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Fenced code block (```lang)
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_string();
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            let raw_code = code_lines.join("\n");
            let job = CachedBlockJob::new(highlight_code_job(&raw_code, pal));
            blocks.push(MdBlock::Code {
                lang,
                raw_code,
                job,
            });
            blocks.push(MdBlock::Spacer(6.0));
            continue;
        }

        // GFM Table
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1].trim()) {
            let headers = split_table_row(trimmed)
                .into_iter()
                .map(|h| strip_md_simple(&h))
                .collect::<Vec<_>>();
            let col_count = headers.len();
            let mut rows = Vec::new();
            i += 2;
            while i < lines.len() && lines[i].trim().contains('|') && !lines[i].trim().is_empty() {
                let raw_row = split_table_row(lines[i].trim());
                let mut cell_jobs = Vec::with_capacity(col_count);
                for c_idx in 0..col_count {
                    let val = raw_row.get(c_idx).map(|s| s.as_str()).unwrap_or("");
                    let (job, _) = build_inline_job_with_links(val, pal, 13.5, pal.text_secondary);
                    let short = val.chars().count() <= 38;
                    cell_jobs.push((CachedBlockJob::new(job), short));
                }
                rows.push(cell_jobs);
                i += 1;
            }
            blocks.push(MdBlock::Table { headers, rows });
            blocks.push(MdBlock::Spacer(6.0));
            continue;
        }

        // Empty line
        if trimmed.is_empty() {
            blocks.push(MdBlock::Spacer(5.0));
            i += 1;
            continue;
        }

        // Horizontal rule
        if trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-' || c == '*') {
            blocks.push(MdBlock::Rule);
            i += 1;
            continue;
        }

        // Headings
        if let Some(h) = trimmed.strip_prefix("#### ") {
            blocks.push(MdBlock::Heading {
                level: 4,
                text: strip_md_simple(h),
            });
            i += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ") {
            blocks.push(MdBlock::Heading {
                level: 3,
                text: strip_md_simple(h),
            });
            i += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            blocks.push(MdBlock::Heading {
                level: 2,
                text: strip_md_simple(h),
            });
            i += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("# ") {
            blocks.push(MdBlock::Heading {
                level: 1,
                text: strip_md_simple(h),
            });
            i += 1;
            continue;
        }

        // Blockquote (group consecutive `> ` lines into a single block)
        if let Some(first_bq) = trimmed.strip_prefix("> ") {
            let mut bq = String::from(first_bq);
            i += 1;
            while i < lines.len() {
                if let Some(next_bq) = lines[i].trim().strip_prefix("> ") {
                    bq.push('\n');
                    bq.push_str(next_bq);
                    i += 1;
                } else {
                    break;
                }
            }
            let (job, links) = build_inline_job_with_links(&bq, pal, 14.5, pal.text_secondary);
            blocks.push(MdBlock::Blockquote {
                job: CachedBlockJob::new(job),
                links,
            });
            continue;
        }

        // Bullet list (- or *)
        if let Some(item_text) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let indent = (line.chars().take_while(|c| *c == ' ').count() as f32 * 4.0).min(24.0);
            let (job, links) = build_inline_job_with_links(item_text, pal, 15.0, pal.text_primary);
            blocks.push(MdBlock::Bullet {
                indent,
                job: CachedBlockJob::new(job),
                links,
            });
            i += 1;
            continue;
        }

        // Numbered list (1. )
        if let Some((num_part, rest_part)) = split_numbered_list(trimmed) {
            let (job, links) = build_inline_job_with_links(rest_part, pal, 15.0, pal.text_primary);
            blocks.push(MdBlock::Numbered {
                num: num_part.to_string(),
                job: CachedBlockJob::new(job),
                links,
            });
            i += 1;
            continue;
        }

        // Normal paragraph
        let mut para = String::from(line);
        i += 1;
        while i < lines.len() {
            let next_t = lines[i].trim();
            if next_t.is_empty()
                || next_t.starts_with("```")
                || next_t.starts_with('#')
                || next_t.starts_with("- ")
                || next_t.starts_with("* ")
                || next_t.starts_with("> ")
                || split_numbered_list(next_t).is_some()
                || (next_t.contains('|')
                    && i + 1 < lines.len()
                    && is_table_separator(lines[i + 1].trim()))
            {
                break;
            }
            para.push('\n');
            para.push_str(lines[i]);
            i += 1;
        }
        let (job, links) = build_inline_job_with_links(&para, pal, 15.0, pal.text_primary);
        blocks.push(MdBlock::Paragraph {
            job: CachedBlockJob::new(job),
            links,
        });
        blocks.push(MdBlock::Spacer(3.0));
    }

    ParsedMarkdown { blocks }
}

/// Renders a pre-parsed `ParsedMarkdown` using cached `Arc<egui::Galley>` handles
/// (O(1) refcount clone per steady-state frame, zero text copying or glyph reshaping).
pub fn render_parsed_markdown(
    ui: &mut Ui,
    parsed: &mut ParsedMarkdown,
    pal: &ThemePalette,
    id_salt: &str,
) {
    let mut code_idx = 0usize;
    let mut table_idx = 0usize;

    for block in &mut parsed.blocks {
        match block {
            MdBlock::Spacer(px) => ui.add_space(*px),
            MdBlock::Rule => {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }
            MdBlock::Heading { level, text } => {
                let (top, sz, bot) = match level {
                    1 => (12.0, 21.5, 5.0),
                    2 => (10.0, 18.5, 4.0),
                    3 => (8.0, 16.5, 3.0),
                    _ => (6.0, 15.5, 2.0),
                };
                ui.add_space(top);
                ui.label(
                    RichText::new(text.as_str())
                        .size(sz)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.add_space(bot);
            }
            MdBlock::Paragraph { job, links } => {
                let g = job.get_or_layout(ui, ui.available_width());
                ui.add(egui::Label::new(g).selectable(true));
                render_link_chips(ui, links, pal);
            }
            MdBlock::Blockquote { job, links } => {
                let resp = Frame::NONE
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin {
                        left: 12,
                        right: 4,
                        top: 2,
                        bottom: 2,
                    })
                    .show(ui, |ui| {
                        let g = job.get_or_layout(ui, ui.available_width());
                        ui.add(egui::Label::new(g).selectable(true));
                        render_link_chips(ui, links, pal);
                    });
                let rect = resp.response.rect;
                ui.painter().line_segment(
                    [
                        egui::pos2(rect.left() + 3.0, rect.top() + 2.0),
                        egui::pos2(rect.left() + 3.0, rect.bottom() - 2.0),
                    ],
                    Stroke::new(2.0_f32, pal.border_strong),
                );
            }
            MdBlock::Bullet { indent, job, links } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(8.0 + *indent);
                    ui.label(RichText::new("•").size(15.0).color(pal.text_muted));
                    ui.vertical(|ui| {
                        let g = job.get_or_layout(ui, ui.available_width());
                        ui.add(egui::Label::new(g).selectable(true));
                        render_link_chips(ui, links, pal);
                    });
                });
            }
            MdBlock::Numbered { num, job, links } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!("{}.", num))
                            .size(14.5)
                            .color(pal.text_muted),
                    );
                    ui.vertical(|ui| {
                        let g = job.get_or_layout(ui, ui.available_width());
                        ui.add(egui::Label::new(g).selectable(true));
                        render_link_chips(ui, links, pal);
                    });
                });
            }
            MdBlock::Code {
                lang,
                raw_code,
                job,
            } => {
                render_code_block(
                    ui,
                    lang,
                    raw_code,
                    job,
                    pal,
                    &format!("{}_code_{}", id_salt, code_idx),
                );
                code_idx += 1;
            }
            MdBlock::Table { headers, rows } => {
                render_table(
                    ui,
                    headers,
                    rows,
                    pal,
                    &format!("{}_tbl_{}", id_salt, table_idx),
                );
                table_idx += 1;
            }
        }
    }
}

fn render_link_chips(ui: &mut Ui, links: &[MdLink], pal: &ThemePalette) {
    if links.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for link in links {
            let btn = egui::Button::new(
                RichText::new(format!("↗ {}", link.label))
                    .size(11.5)
                    .color(pal.blue),
            )
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .corner_radius(CornerRadius::same(8));
            if ui.add(btn).on_hover_text(&link.url).clicked() {
                let _ = platform::open_http_url_in_os(&link.url);
            }
        }
    });
}

fn is_table_separator(s: &str) -> bool {
    if !s.contains('-') || !s.contains('|') {
        return false;
    }
    s.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn split_table_row(s: &str) -> Vec<String> {
    s.trim_matches('|')
        .split('|')
        .map(|c| c.trim().to_string())
        .collect()
}

fn split_numbered_list(s: &str) -> Option<(&str, &str)> {
    let dot = s.find(". ")?;
    let num = &s[..dot];
    if !num.is_empty() && num.len() <= 3 && num.chars().all(|c| c.is_ascii_digit()) {
        Some((num, &s[dot + 2..]))
    } else {
        None
    }
}

fn strip_md_simple(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

fn render_table(
    ui: &mut Ui,
    headers: &[String],
    rows: &mut [Vec<(CachedBlockJob, bool)>],
    pal: &ThemePalette,
    salt: &str,
) {
    Frame::NONE
        .fill(if pal.dark {
            Color32::from_rgb(26, 26, 26)
        } else {
            Color32::from_rgb(250, 250, 250)
        })
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt(salt).show(ui, |ui| {
                egui::Grid::new(format!("{}_grid", salt))
                    .spacing([24.0, 8.0])
                    .min_col_width(96.0)
                    .striped(true)
                    .show(ui, |ui| {
                        for h in headers {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(h).size(13.5).strong().color(pal.text_primary),
                                )
                                .extend(),
                            );
                        }
                        ui.end_row();
                        for row in rows {
                            for (job, short) in row {
                                let wrap_w = if *short { f32::INFINITY } else { 280.0 };
                                let g = job.get_or_layout(ui, wrap_w);
                                ui.add(egui::Label::new(g));
                            }
                            ui.end_row();
                        }
                    });
            });
        });
}

fn render_code_block(
    ui: &mut Ui,
    lang: &str,
    code: &str,
    job: &mut CachedBlockJob,
    pal: &ThemePalette,
    salt: &str,
) {
    Frame::NONE
        .fill(pal.bg_code)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            Frame::NONE
                .fill(pal.bg_code_header)
                .corner_radius(CornerRadius {
                    nw: 11,
                    ne: 11,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(Margin::symmetric(14, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if lang.is_empty() { "texto" } else { lang })
                                .size(12.0)
                                .color(pal.text_secondary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let btn = egui::Button::new(
                                RichText::new("Copiar código")
                                    .size(11.5)
                                    .color(pal.text_secondary),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(btn).clicked() {
                                ui.ctx().copy_text(code.to_string());
                            }
                        });
                    });
                });

            Frame::NONE
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    egui::ScrollArea::horizontal().id_salt(salt).show(ui, |ui| {
                        let g = job.get_or_layout(ui, f32::INFINITY);
                        ui.add(egui::Label::new(g).selectable(true));
                    });
                });
        });
}

fn highlight_code_job(code: &str, pal: &ThemePalette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let base_color = if pal.dark {
        Color32::from_rgb(229, 231, 235)
    } else {
        Color32::from_rgb(31, 41, 55)
    };
    let kw_color = if pal.dark {
        Color32::from_rgb(223, 133, 255)
    } else {
        Color32::from_rgb(147, 51, 234)
    };
    let str_color = if pal.dark {
        Color32::from_rgb(134, 239, 172)
    } else {
        Color32::from_rgb(21, 128, 61)
    };
    let num_color = if pal.dark {
        Color32::from_rgb(246, 185, 99)
    } else {
        Color32::from_rgb(180, 83, 9)
    };
    let cmt_color = if pal.dark {
        Color32::from_rgb(124, 133, 148)
    } else {
        Color32::from_rgb(107, 114, 128)
    };

    let fmt = |color: Color32, italics: bool| TextFormat {
        font_id: FontId::new(13.0, FontFamily::Monospace),
        color,
        italics,
        ..Default::default()
    };

    for (line_i, line) in code.lines().enumerate() {
        if line_i > 0 {
            job.append("\n", 0.0, fmt(base_color, false));
        }
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // Comment `//` or `#`
            if (bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/')
                || (bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()))
            {
                job.append(&line[i..], 0.0, fmt(cmt_color, true));
                break;
            }
            // String `"..."` or `'...'` (UTF-8 char-boundary safe even with `\<non-ascii>`)
            if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        if let Some(escaped_ch) = line[i..].chars().next() {
                            i += escaped_ch.len_utf8();
                        }
                        continue;
                    }
                    if bytes[i] == q {
                        i += 1;
                        break;
                    }
                    if let Some(ch) = line[i..].chars().next() {
                        i += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                job.append(&line[start..i], 0.0, fmt(str_color, false));
                continue;
            }
            // Identifier / keyword
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &line[start..i];
                let is_kw = matches!(
                    word,
                    "fn" | "let"
                        | "mut"
                        | "pub"
                        | "struct"
                        | "enum"
                        | "impl"
                        | "match"
                        | "if"
                        | "else"
                        | "for"
                        | "while"
                        | "loop"
                        | "return"
                        | "use"
                        | "mod"
                        | "async"
                        | "await"
                        | "def"
                        | "class"
                        | "import"
                        | "from"
                        | "const"
                        | "var"
                        | "function"
                        | "export"
                        | "try"
                        | "catch"
                        | "true"
                        | "false"
                        | "null"
                        | "None"
                        | "Some"
                        | "Ok"
                        | "Err"
                        | "self"
                        | "Self"
                        | "where"
                        | "trait"
                        | "type"
                        | "interface"
                );
                job.append(
                    word,
                    0.0,
                    fmt(if is_kw { kw_color } else { base_color }, false),
                );
                continue;
            }
            // Number
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                job.append(&line[start..i], 0.0, fmt(num_color, false));
                continue;
            }
            // Any other UTF-8 char
            if let Some(ch) = line[i..].chars().next() {
                let next = i + ch.len_utf8();
                job.append(&line[i..next], 0.0, fmt(base_color, false));
                i = next;
            } else {
                break;
            }
        }
    }
    job
}

/// Strictly O(n) inline Markdown parser: each unclosed delimiter class (`\``, `**`, `*`, `[`)
/// can fail a forward search at most once across the entire string, eliminating quadratic
/// backtracking on adversarial or incomplete streaming input. Also extracts validated HTTP(S)
/// link targets so links remain clickable.
pub fn build_inline_job_with_links(
    text: &str,
    pal: &ThemePalette,
    size: f32,
    default_color: Color32,
) -> (LayoutJob, Vec<MdLink>) {
    let mut job = LayoutJob::default();
    let mut links = Vec::new();

    let normal = TextFormat {
        font_id: FontId::new(size, FontFamily::Proportional),
        color: default_color,
        ..Default::default()
    };
    let bold = TextFormat {
        font_id: FontId::new(size, FontFamily::Name("semibold".into())),
        color: pal.text_primary,
        ..Default::default()
    };
    let italic = TextFormat {
        font_id: FontId::new(size, FontFamily::Proportional),
        color: default_color,
        italics: true,
        ..Default::default()
    };
    let code = TextFormat {
        font_id: FontId::new((size - 1.5).max(11.5), FontFamily::Monospace),
        color: pal.text_primary,
        background: pal.bg_inline_code,
        ..Default::default()
    };
    let link_fmt = TextFormat {
        font_id: FontId::new(size, FontFamily::Proportional),
        color: pal.blue,
        underline: Stroke::new(1.0_f32, pal.blue),
        ..Default::default()
    };

    let mut no_more_tick = false;
    let mut no_more_double_star = false;
    let mut no_more_single_star = false;
    let mut no_more_link = false;

    let mut rest = text;
    while !rest.is_empty() {
        // Inline code `...`
        if !no_more_tick {
            if let Some(after_tick) = rest.strip_prefix('`') {
                if let Some(end) = after_tick.find('`') {
                    job.append(&after_tick[..end], 0.0, code.clone());
                    rest = &after_tick[end + 1..];
                    continue;
                } else {
                    no_more_tick = true;
                }
            }
        }
        // Bold **...**
        if !no_more_double_star {
            if let Some(after_b) = rest.strip_prefix("**") {
                if let Some(end) = after_b.find("**") {
                    job.append(&after_b[..end], 0.0, bold.clone());
                    rest = &after_b[end + 2..];
                    continue;
                } else {
                    no_more_double_star = true;
                }
            }
        }
        // Link [label](url)
        if !no_more_link {
            if let Some(after_lb) = rest.strip_prefix('[') {
                if let Some(mid) = after_lb.find("](") {
                    let label = &after_lb[..mid];
                    let after_mid = &after_lb[mid + 2..];
                    if let Some(end_p) = after_mid.find(')') {
                        let url = after_mid[..end_p].trim();
                        if !label.contains('\n') && !url.contains('\n') {
                            job.append(label, 0.0, link_fmt.clone());
                            if platform::is_safe_http_url(url)
                                && !links.iter().any(|l: &MdLink| l.url == url)
                            {
                                links.push(MdLink {
                                    label: if label.is_empty() {
                                        url.to_string()
                                    } else {
                                        label.to_string()
                                    },
                                    url: url.to_string(),
                                });
                            }
                            rest = &after_mid[end_p + 1..];
                            continue;
                        }
                    } else {
                        no_more_link = true;
                    }
                } else {
                    no_more_link = true;
                }
            }
        }
        // Italic *...*
        if !no_more_single_star {
            if let Some(after_i) = rest.strip_prefix('*') {
                if !after_i.starts_with('*') && !after_i.starts_with(' ') {
                    if let Some(end) = after_i.find('*') {
                        job.append(&after_i[..end], 0.0, italic.clone());
                        rest = &after_i[end + 1..];
                        continue;
                    } else {
                        no_more_single_star = true;
                    }
                }
            }
        }

        // Consume up to the next candidate delimiter (UTF-8 char-boundary safe)
        let first_len = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        let next_pos = rest[first_len..]
            .find(|c| {
                (c == '`' && !no_more_tick)
                    || (c == '*' && (!no_more_double_star || !no_more_single_star))
                    || (c == '[' && !no_more_link)
            })
            .map(|p| p + first_len)
            .unwrap_or(rest.len());
        job.append(&rest[..next_pos], 0.0, normal.clone());
        rest = &rest[next_pos..];
    }

    (job, links)
}

pub fn render_diff_view(ui: &mut Ui, diff: &str, pal: &ThemePalette, salt: &str) {
    const MAX_DIFF_LINES: usize = 500;
    let add_bg = Color32::from_rgba_unmultiplied(16, 163, 127, 36);
    let del_bg = Color32::from_rgba_unmultiplied(239, 68, 68, 36);
    let hunk_bg = Color32::from_rgba_unmultiplied(96, 165, 250, 28);
    let add_fg = if pal.dark {
        Color32::from_rgb(134, 239, 172)
    } else {
        Color32::from_rgb(21, 128, 61)
    };
    let del_fg = if pal.dark {
        Color32::from_rgb(252, 165, 165)
    } else {
        Color32::from_rgb(185, 28, 28)
    };
    let hunk_fg = if pal.dark {
        Color32::from_rgb(147, 197, 253)
    } else {
        Color32::from_rgb(29, 78, 216)
    };

    let total_lines = diff.lines().count();

    egui::ScrollArea::both()
        .id_salt(salt)
        .max_height(340.0)
        .show(ui, |ui| {
            let mut job = LayoutJob::default();
            for (idx, line) in diff.lines().take(MAX_DIFF_LINES).enumerate() {
                if idx > 0 {
                    job.append(
                        "\n",
                        0.0,
                        TextFormat::simple(FontId::monospace(12.0), pal.text_secondary),
                    );
                }
                let (fg, bg) = if line.starts_with('+') && !line.starts_with("+++") {
                    (add_fg, add_bg)
                } else if line.starts_with('-') && !line.starts_with("---") {
                    (del_fg, del_bg)
                } else if line.starts_with("@@") || line.starts_with("diff ") {
                    (hunk_fg, hunk_bg)
                } else {
                    (pal.text_secondary, Color32::TRANSPARENT)
                };
                job.append(
                    line,
                    0.0,
                    TextFormat {
                        font_id: FontId::monospace(12.0),
                        color: fg,
                        background: bg,
                        ..Default::default()
                    },
                );
            }
            ui.add(egui::Label::new(job).selectable(true));
            if total_lines > MAX_DIFF_LINES {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "... +{} linhas omitidas na prévia (use Copiar para o diff completo)",
                        total_lines - MAX_DIFF_LINES
                    ))
                    .size(11.5)
                    .color(pal.text_muted),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_md_handles_portuguese_utf8_and_preserves_http_links() {
        let pal = ThemePalette::dark();
        let text = "É possível usar **ação**, `código`, *ênfase* — além de [OpenAI](https://openai.com) e [bad](javascript:alert(1)) e çãõé!";
        let (job, links) = build_inline_job_with_links(text, &pal, 15.0, pal.text_primary);
        assert!(job.text.contains("ação"));
        assert!(job.text.contains("código"));
        assert!(job.text.contains("çãõé!"));
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].label, "OpenAI");
        assert_eq!(links[0].url, "https://openai.com");
    }

    #[test]
    fn inline_md_is_linear_on_pathological_unclosed_delimiters() {
        let pal = ThemePalette::dark();
        let adversarial = format!(
            "{}{}{}",
            "[".repeat(20_000),
            "[x](y ".repeat(10_000),
            "* ".repeat(10_000)
        );
        let t0 = std::time::Instant::now();
        let (job, links) = build_inline_job_with_links(&adversarial, &pal, 15.0, pal.text_primary);
        assert!(
            t0.elapsed().as_millis() < 500,
            "parser took too long: {:?}",
            t0.elapsed()
        );
        assert_eq!(job.text.len(), adversarial.len());
        assert!(links.is_empty());
    }

    #[test]
    fn syntax_highlighter_preserves_utf8_comments_and_escaped_non_ascii() {
        let pal = ThemePalette::dark();
        let code = "fn main() {\n    // Comentário com acentuação: ação!\n    let msg = \"Olá, \\é mundo 🚀\";\n    let n = 42.5;\n}";
        let job = highlight_code_job(code, &pal);
        assert_eq!(job.text, code);
        assert!(job.sections.len() >= 6);
    }

    #[test]
    fn table_helpers_parse_gfm_rows() {
        assert!(is_table_separator("|---|---|---:|"));
        assert!(!is_table_separator("| col1 | col2 |"));
        assert_eq!(
            split_table_row("| Rust | 51 MB | 27x |"),
            vec!["Rust", "51 MB", "27x"]
        );
    }
}
