//! The preview and the viewer: zoom, turn, pan, the red pen, Markdown.

use super::Command;
use crate::app::{listed, media_flags, media_origin, prefetch_paths, App};
use crate::i18n::{tf, Tr};
use crate::mode::Mode;
use crate::preview::{prefetch_around, step_media, ZoomStop};
use crate::zoom::{Pan, Zoom};

impl App {
    /// The preview and the viewer: zoom, turn, pan, the red pen, Markdown.
    pub(super) fn apply_view(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::Annotate if matches!(self.mode, Mode::Preview) => self.start_annotation(),
            Command::ToggleFullscreen if matches!(self.mode, Mode::Preview) => {
                self.toggle_fullscreen();
            }
            Command::RotateRight if matches!(self.mode, Mode::Preview) => self.rotate_preview(true),
            Command::RotateLeft if matches!(self.mode, Mode::Preview) => self.rotate_preview(false),
            Command::ZoomIn if matches!(self.mode, Mode::Preview) => {
                let done = self.preview.zoom_in();
                self.zoomed(done);
            }
            Command::ZoomOut if matches!(self.mode, Mode::Preview) => {
                let done = self.preview.zoom_out();
                self.zoomed(done);
            }
            Command::ZoomReset if matches!(self.mode, Mode::Preview) => {
                if self.preview.zoom_reset() {
                    self.notify_info(Tr::new("Whole image", "全体を表示"));
                }
            }
            Command::PanLeft if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Left),
            Command::PanDown if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Down),
            Command::PanUp if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Up),
            Command::PanRight if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Right),
            Command::ToggleTextPreview if filer => self.toggle_text_preview(),
            Command::ToggleMarkdown => self.toggle_markdown(),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// `j` / `k` in the preview: show the `n`-th next / previous image or
    /// video, moving the cursor along. Stops at the end of the list.
    pub(super) fn preview_step(&mut self, n: usize, down: bool) {
        let steps = self.preview_step_quiet(n, down);
        if steps < n {
            self.notify_info(if down {
                Tr::new("No next image or video", "次の画像・動画がない")
            } else {
                Tr::new("No previous image or video", "前の画像・動画がない")
            });
        }
    }

    /// `PageDown` / `PageUp` (`]` / `[`) in the preview: show the `n`-th
    /// next / previous page of a document. Nothing happens for images and
    /// videos, or before the document is converted.
    pub(super) fn preview_page(&mut self, n: usize, down: bool) {
        // The guard may have changed since (`Ctrl-r`).
        self.preview.set_guard(&self.journal.sensitive);
        match self.preview.step_page(n, down) {
            Some(steps) if steps < n => self.notify_info(if down {
                Tr::new("No next page", "次のページがない")
            } else {
                Tr::new("No previous page", "前のページがない")
            }),
            _ => {}
        }
    }

    /// Tell how far `+` / `-` zoomed the preview, or why it did not.
    pub(super) fn zoomed(&mut self, done: Result<Zoom, ZoomStop>) {
        match done {
            Ok(z) if z.is_whole() => self.notify_info(Tr::new("Whole image", "全体を表示")),
            Ok(z) => {
                let label = z.label();
                self.notify_info(tf!(
                    "Zoom {label}  H J K L move  = whole image",
                    "拡大 {label}  H J K L で動かす  = で全体"
                ));
            }
            Err(ZoomStop::Limit) => {
                let label = self.preview.zoom().label();
                self.notify_info(tf!(
                    "Zoom {label}: as far as it goes",
                    "拡大 {label}: これ以上は変えられない"
                ));
            }
            Err(_) => self.notify_info(Tr::new("No image to zoom", "拡大できる画像がない")),
        }
    }

    /// `H` / `J` / `K` / `L` in the preview.
    pub(super) fn pan_preview(&mut self, dir: Pan) {
        match self.preview.pan(dir) {
            Ok(_) => {}
            Err(ZoomStop::NotZoomed) => {
                self.notify_info(Tr::new("Zoom in first (+)", "先に + で拡大する"));
            }
            Err(_) => self.notify_info(Tr::new("No image to zoom", "拡大できる画像がない")),
        }
    }

    /// `r` / `R` in the preview: turn the shown image a quarter turn
    /// clockwise / counterclockwise (the file is not changed).
    pub(super) fn rotate_preview(&mut self, clockwise: bool) {
        if !self.preview.rotate(clockwise) {
            self.notify_info(Tr::new("Only images can be rotated", "回せるのは画像だけ"));
        }
    }

    /// `Home` / `End` (`gg` / `G`) in the preview: show the first / last
    /// image or video of the list. Nothing to report when already there.
    pub(super) fn preview_to_end(&mut self, down: bool) {
        self.preview_step_quiet(usize::MAX, down);
    }

    /// Move the preview up to `n` images or videos; returns the steps taken.
    pub(super) fn preview_step_quiet(&mut self, n: usize, down: bool) -> usize {
        let pane = self.current_pane_mut();
        let flags = media_flags(pane);
        let (idx, steps) = step_media(&flags, pane.selected, n, down);
        if steps > 0 {
            pane.selected = idx;
            let shown = listed(&pane.items[idx]);
            let prefetch = prefetch_paths(pane, prefetch_around(&flags, idx, down));
            let origin = media_origin(pane);
            self.preview.set_guard(&self.journal.sensitive);
            self.preview.show_from(origin, shown, prefetch);
        }
        steps
    }

    /// `m` in the text viewer, `T` in the file list (for the text
    /// preview): rendered / source Markdown. For an HTML file (`T` in the
    /// preview too): drawn as an image / its text.
    pub(super) fn toggle_markdown(&mut self) {
        if self.toggle_html() {
            return;
        }
        let source = match &mut self.mode {
            Mode::Viewer {
                doc,
                offset,
                at_end,
                diff: false,
            } => {
                let switched = doc.toggle_markdown();
                if switched {
                    // Row offsets of the two views do not correspond.
                    *offset = 0;
                    *at_end = false;
                }
                switched.then(|| doc.shows_markdown_source())
            }
            Mode::Filer => self
                .text_preview
                .as_mut()
                .and_then(crate::text_view::PanePreview::toggle_markdown),
            _ => return,
        };
        match source {
            Some(true) => self.notify_info(Tr::new("Markdown: source", "Markdown: 元のテキスト")),
            Some(false) => self.notify_info(Tr::new("Markdown: rendered", "Markdown: 整形表示")),
            None => self.notify_info(Tr::new("No Markdown shown", "Markdown を表示していない")),
        }
    }

    /// `T` (file list with the `P` preview, preview) and `m` (viewer) on
    /// an HTML file a browser can draw: switch between the image and the
    /// text. False when no HTML file is shown there.
    pub(super) fn toggle_html(&mut self) -> bool {
        let Some(path) = self.selected_path() else {
            return false;
        };
        if !crate::html::previewable(&path) || self.is_dir_in_pane(&path) {
            return false;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let to_text = match &self.mode {
            Mode::Filer => {
                let Some(preview) = self.text_preview.as_mut() else {
                    return false;
                };
                preview.html_source = !preview.html_source;
                // Shown again (as an image, or read as text).
                preview.hold(String::new());
                let to_text = preview.html_source;
                self.sync_text_preview();
                to_text
            }
            Mode::Preview if self.preview.current() == Some(path.as_path()) => {
                self.close_preview();
                self.on_enter();
                true
            }
            Mode::Viewer {
                doc, diff: false, ..
            } if !doc.is_markdown() && doc.title == name => {
                self.mode = Mode::Filer;
                self.open_preview(&path);
                false
            }
            _ => return false,
        };
        self.notify_info(if to_text {
            Tr::new("HTML: text", "HTML: テキスト")
        } else {
            Tr::new("HTML: image", "HTML: 画像")
        });
        true
    }
}
