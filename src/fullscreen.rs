//! The `Enter` preview over the whole screen (`f`, #180).
//!
//! - [`crate::app::ScreenLayout::preview_fullscreen`] says whether the
//!   preview of images, videos and documents (`Mode::Preview`, and the red
//!   pen started from it) covers kura's whole screen instead of the pane
//!   opposite to the active one. It starts as `[preview] fullscreen`
//!   (default false) and is kept when the preview is closed, so the next
//!   preview opens the way the last one was left.
//! - Switching it clears the screen before the next draw: the image is
//!   drawn again at the new size, and a terminal graphics image (Kitty,
//!   ...) must not stay behind where the old one was.
//! - Inside the TUI herdr, kura's own pane is zoomed as well while the
//!   preview covers the screen, and unzoomed when it no longer does — but
//!   only when kura zoomed it: a pane the user had zoomed already stays
//!   zoomed. `[preview] pane_zoom = false` turns this off. The request
//!   goes to herdr's socket (`pane.zoom` for `HERDR_PANE_ID`, the pane
//!   kura runs in), like the other herdr requests of [`crate::ade`]: no
//!   shell and no `herdr` program is run. Herdr.app (`hc`) has no way to
//!   zoom a pane from outside, so nothing happens there, nor outside herdr.
//!
//! [`App::sync_pane_zoom`] compares what is shown with what was asked of
//! herdr, once per turn of the event loop, so every way out of the preview
//! (keys, the mouse, `kura msg`, quitting) unzooms the pane;
//! [`zoom_request`] is the decision, without the socket.

use serde_json::{json, Value};

use crate::ade::{Ade, HerdrClient};
use crate::app::{App, ScreenLayout};
use crate::i18n::tt;
use crate::mode::Mode;

/// What to ask herdr for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomMode {
    On,
    Off,
}

impl ZoomMode {
    fn name(self) -> &'static str {
        match self {
            ZoomMode::On => "on",
            ZoomMode::Off => "off",
        }
    }
}

/// kura's pane zoom in herdr, for the full-screen preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaneZoom {
    /// The zoom was asked for (whatever came of it): not asked again
    /// until the full-screen preview ends.
    pub asked: bool,
    /// herdr zoomed the pane on that request (it was not zoomed before),
    /// so kura unzooms it when the full-screen preview ends.
    pub zoomed: bool,
}

/// What to ask herdr for, if anything. `herdr`: kura runs in a pane of the
/// TUI herdr whose id it knows; `enabled`: `[preview] pane_zoom`;
/// `want`: the preview covers the screen now.
pub fn zoom_request(herdr: bool, enabled: bool, want: bool, state: PaneZoom) -> Option<ZoomMode> {
    if !herdr {
        return None;
    }
    match (want && enabled, state.asked) {
        (true, false) => Some(ZoomMode::On),
        (false, true) if state.zoomed => Some(ZoomMode::Off),
        _ => None,
    }
}

/// Whether `mode` shows the `Enter` preview, or the red pen started from
/// it, or a dialog / the key help opened over one of them.
pub fn shows_preview(mode: &Mode) -> bool {
    match mode {
        Mode::Preview | Mode::Annotate { .. } => true,
        Mode::SendTarget { back, .. } | Mode::Help { back, .. } => shows_preview(back),
        _ => false,
    }
}

/// The socket and kura's own pane in the TUI herdr; None elsewhere (or
/// without `HERDR_PANE_ID`: kura never zooms a pane it is not sure is its
/// own).
fn herdr_pane(ade: &Ade) -> Option<(&std::path::Path, &str)> {
    match ade {
        Ade::Herdr(env) => Some((env.socket.as_path(), env.pane_id.as_deref()?)),
        _ => None,
    }
}

/// Whether herdr changed the zoom, from the result of `pane.zoom`.
fn zoom_changed(result: &Value) -> bool {
    let zoom = result.get("zoom").unwrap_or(result);
    zoom.get("zoom_changed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

impl ScreenLayout {
    /// `f` in the preview: over the whole screen, or back in the pane.
    pub fn toggle_fullscreen(&mut self) {
        self.preview_fullscreen = !self.preview_fullscreen;
        self.clear_screen = true;
    }
}

impl App {
    /// Zoom or unzoom kura's pane in herdr to follow the full-screen
    /// preview (see the module doc). Called once per turn of the event
    /// loop; cheap when nothing changes.
    pub fn sync_pane_zoom(&mut self) {
        let want = self.layout.preview_fullscreen && shows_preview(&self.mode);
        let enabled = crate::config::settings().preview_pane_zoom();
        self.zoom_pane(want, enabled);
    }

    /// `w`: zoom kura's pane in herdr while a video plays, from the file
    /// list and the half-screen preview too (`[preview] pane_zoom`). The
    /// next [`App::sync_pane_zoom`] unzooms it unless the full-screen
    /// preview still covers the screen.
    pub fn zoom_for_video(&mut self) {
        let enabled = crate::config::settings().preview_pane_zoom();
        self.zoom_pane(true, enabled);
    }

    /// Unzoom the pane if kura zoomed it (before quitting).
    pub fn release_pane_zoom(&mut self) {
        self.zoom_pane(false, false);
    }

    fn zoom_pane(&mut self, want: bool, enabled: bool) {
        let pane = herdr_pane(&self.agent.ade)
            .filter(|_| self.agent.ade.supports(crate::ade::Feature::PaneZoom))
            .map(|(s, p)| (s.to_path_buf(), p.to_string()));
        let Some(mode) = zoom_request(pane.is_some(), enabled, want, self.layout.pane_zoom) else {
            if !(want && enabled) {
                self.layout.pane_zoom = PaneZoom::default();
            }
            return;
        };
        let Some((socket, pane_id)) = pane else {
            return;
        };
        let result = HerdrClient::new(socket).request(
            "pane.zoom",
            json!({ "pane_id": pane_id, "mode": mode.name() }),
        );
        self.layout.pane_zoom = match mode {
            ZoomMode::On => PaneZoom {
                asked: true,
                zoomed: result.as_ref().is_ok_and(zoom_changed),
            },
            ZoomMode::Off => PaneZoom::default(),
        };
        if let Err(e) = result {
            self.notify_error(tt!(
                "Cannot zoom the pane: {e}",
                "ペインを拡大できない: {e}"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use ratatui_image::picker::Picker;

    #[test]
    fn zoom_is_asked_once_and_undone_only_when_kura_zoomed() {
        let none = PaneZoom::default();
        let asked = PaneZoom {
            asked: true,
            zoomed: false,
        };
        let zoomed = PaneZoom {
            asked: true,
            zoomed: true,
        };
        let on = Some(ZoomMode::On);
        let off = Some(ZoomMode::Off);
        // (herdr, enabled, want, state) -> request
        let cases = [
            // Outside the TUI herdr (Herdr.app, a plain terminal): never.
            ((false, true, true, none), None),
            ((false, true, false, zoomed), None),
            // Full screen: zoom once.
            ((true, true, true, none), on),
            ((true, true, true, asked), None),
            ((true, true, true, zoomed), None),
            // Turned off in the config file.
            ((true, false, true, none), None),
            // Back in the pane: unzoom only what kura zoomed.
            ((true, true, false, zoomed), off),
            ((true, true, false, asked), None),
            ((true, true, false, none), None),
            // Turned off while zoomed: unzoom too.
            ((true, false, true, zoomed), off),
        ];
        for ((herdr, enabled, want, state), expected) in cases {
            assert_eq!(
                zoom_request(herdr, enabled, want, state),
                expected,
                "herdr={herdr} enabled={enabled} want={want} {state:?}"
            );
        }
    }

    #[test]
    fn the_preview_is_shown_under_its_dialogs() {
        assert!(shows_preview(&Mode::Preview));
        assert!(shows_preview(&Mode::Annotate {
            step: crate::mode::AnnotateStep::Draw
        }));
        let help_over = |back: Mode| Mode::Help {
            of: crate::keymap::KeyMode::Preview,
            rows: Vec::new(),
            selected: 0,
            back: Box::new(back),
        };
        assert!(shows_preview(&help_over(Mode::Preview)));
        assert!(!shows_preview(&help_over(Mode::Filer)));
        assert!(!shows_preview(&Mode::Filer));
    }

    #[test]
    fn only_kuras_own_pane_in_the_tui_herdr_is_zoomed() {
        let env = crate::ade::HerdrEnv {
            socket: "/s".into(),
            pane_id: Some("w1:p1".into()),
            workspace_id: None,
            tab_id: None,
            send_confirm_always: false,
        };
        assert_eq!(
            herdr_pane(&Ade::Herdr(env.clone())),
            Some((std::path::Path::new("/s"), "w1:p1"))
        );
        let no_pane = crate::ade::HerdrEnv {
            pane_id: None,
            ..env
        };
        assert_eq!(herdr_pane(&Ade::Herdr(no_pane)), None);
        let hc = Ade::HerdrCore {
            terminal_id: "t1".into(),
        };
        assert_eq!(herdr_pane(&hc), None);
        assert_eq!(herdr_pane(&Ade::None), None);
    }

    #[test]
    fn zoom_changed_is_read_from_the_result() {
        let reply = |changed: bool| json!({"type": "pane_zoom", "zoom": {"zoom_changed": changed, "zoomed": true}});
        assert!(zoom_changed(&reply(true)));
        assert!(!zoom_changed(&reply(false)));
        assert!(!zoom_changed(&json!({"type": "ok"})));
    }

    fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let app = App::with_dir(Picker::halfblocks(), dir.path().to_path_buf()).unwrap();
        (dir, app)
    }

    #[test]
    fn f_switches_the_preview_and_the_next_preview_keeps_it() {
        let (_dir, mut app) = app();
        // Only in the preview.
        let _ = app.apply(Command::ToggleFullscreen);
        assert!(!app.layout.preview_fullscreen);
        app.mode = Mode::Preview;
        let _ = app.apply(Command::ToggleFullscreen);
        assert!(app.layout.preview_fullscreen);
        assert!(app.layout.clear_screen, "the old image is cleared");
        // Closed and opened again: still over the whole screen.
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(app.layout.preview_fullscreen);
        app.mode = Mode::Preview;
        let _ = app.apply(Command::ToggleFullscreen);
        assert!(!app.layout.preview_fullscreen);
    }

    /// Draw the whole screen; the map of what the mouse can point at.
    fn draw(app: &mut App, w: u16, h: u16) -> (String, crate::mouse::ScreenMap) {
        use ratatui::{backend::TestBackend, Terminal};
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| crate::ui::ui(f, app)).unwrap();
        let buf = term.backend().buffer();
        let text = (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        (text, app.layout.screen.clone())
    }

    /// An app showing the preview of `a.png` (64 × 32 pixels).
    fn previewing() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        image::RgbaImage::from_pixel(64, 32, image::Rgba([255, 255, 255, 255]))
            .save(dir.path().join("a.png"))
            .unwrap();
        let mut app = App::with_dir(Picker::halfblocks(), dir.path().to_path_buf()).unwrap();
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Preview));
        app.preview.wait_idle();
        let _ = app.preview.poll();
        (dir, app)
    }

    #[test]
    fn the_full_screen_preview_hides_the_file_list_but_not_the_status_line() {
        let (_dir, mut app) = previewing();
        let (half, map) = draw(&mut app, 120, 20);
        assert!(half.contains("a.png"));
        assert!(map.left.is_some() && map.split.is_some());
        let _ = app.apply(Command::ToggleFullscreen);
        let (full, map) = draw(&mut app, 120, 20);
        // The preview takes the whole width between the header and the
        // status line; no list or border is left for the mouse.
        assert_eq!(map.preview, Some(ratatui::layout::Rect::new(0, 1, 120, 17)));
        assert!(map.left.is_none() && map.right.is_none() && map.split.is_none());
        let status = full.lines().nth(18).unwrap();
        assert!(status.contains("f: half screen"), "{status}");
        assert!(status.contains("a: red pen"), "{status}");
        // The wheel still steps through the files.
        let mut mouse = crate::mouse::MouseState::default();
        let ev = crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::ScrollDown,
            column: 10,
            row: 5,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        let action = mouse
            .translate(
                &map,
                &app.mode,
                app.layout.pane_ratio,
                false,
                ev,
                std::time::Instant::now(),
            )
            .unwrap();
        assert_eq!(action.commands, [Command::MoveDown(1)]);
    }

    #[test]
    fn the_red_pen_on_the_full_screen_marks_the_same_pixels() {
        let (_dir, mut app) = previewing();
        // The centre of the image, pointed at with the mouse, in the half
        // and in the full-screen preview.
        let mut centres = Vec::new();
        for full in [false, true] {
            app.layout.preview_fullscreen = full;
            let _ = app.apply(Command::Annotate);
            assert!(matches!(app.mode, Mode::Annotate { .. }));
            let (_, map) = draw(&mut app, 120, 30);
            let image = map.annotate.unwrap();
            // Drawn larger over the whole screen.
            assert_eq!(image.width > 60, full, "{image:?}");
            let (col, row) = (image.x + image.width / 2, image.y + image.height / 2);
            let _ = app.apply(Command::PenDown { col, row });
            let _ = app.apply(Command::PenUp);
            let session = app.annotation.as_ref().unwrap();
            let Some(crate::annotate::Mark::Stroke(points)) = session.marks.first() else {
                panic!("{:?}", session.marks);
            };
            centres.push(points[0]);
            // Out of the red pen, throwing the line away.
            app.annotation = None;
            app.mode = Mode::Preview;
        }
        for (x, y) in centres {
            assert!((28..=36).contains(&x) && (12..=20).contains(&y), "{x},{y}");
        }
    }

    /// A fake herdr answering `pane.zoom` with `zoom_changed`.
    #[cfg(unix)]
    fn fake_herdr(changed: bool) -> Option<crate::ade::tests::FakeHerdr> {
        crate::ade::tests::FakeHerdr::start(move |req| {
            Some(
                json!({"id": req["id"], "result": {"type": "pane_zoom", "zoom": {
                    "changed": changed, "zoom_changed": changed, "focus_changed": false,
                    "pane_id": "w1:p1", "focused_pane_id": "w1:p1", "zoomed": true,
                }}}),
            )
        })
    }

    #[cfg(unix)]
    fn sent(fake: &crate::ade::tests::FakeHerdr) -> Vec<Value> {
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| json!([r["method"], r["params"]]))
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn herdr_zooms_kuras_pane_while_the_preview_covers_the_screen() {
        let Some(fake) = fake_herdr(true) else {
            return;
        };
        let (_dir, mut app) = app();
        app.agent.ade = Ade::Herdr(fake.env());
        app.mode = Mode::Preview;
        app.sync_pane_zoom();
        assert!(sent(&fake).is_empty(), "half the screen: no zoom");
        let _ = app.apply(Command::ToggleFullscreen);
        app.sync_pane_zoom();
        app.sync_pane_zoom();
        // Closing the preview unzooms; opening it again zooms again.
        let _ = app.apply(Command::Back);
        app.sync_pane_zoom();
        app.mode = Mode::Preview;
        app.sync_pane_zoom();
        // Quitting unzooms.
        app.release_pane_zoom();
        let on = json!(["pane.zoom", {"pane_id": "w1:p1", "mode": "on"}]);
        let off = json!(["pane.zoom", {"pane_id": "w1:p1", "mode": "off"}]);
        assert_eq!(sent(&fake), vec![on.clone(), off.clone(), on, off]);
        assert!(app.message.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_pane_zoomed_before_stays_zoomed() {
        // herdr: already zoomed (or the only pane), nothing changed.
        let Some(fake) = fake_herdr(false) else {
            return;
        };
        let (_dir, mut app) = app();
        app.agent.ade = Ade::Herdr(fake.env());
        app.layout.preview_fullscreen = true;
        app.mode = Mode::Preview;
        app.sync_pane_zoom();
        let _ = app.apply(Command::ToggleFullscreen);
        app.sync_pane_zoom();
        app.release_pane_zoom();
        let on = json!(["pane.zoom", {"pane_id": "w1:p1", "mode": "on"}]);
        assert_eq!(sent(&fake), vec![on]);
    }

    #[cfg(unix)]
    #[test]
    fn herdr_zooms_kuras_pane_while_a_video_plays() {
        let Some(fake) = fake_herdr(true) else {
            return;
        };
        let (_dir, mut app) = app();
        app.agent.ade = Ade::Herdr(fake.env());
        let on = json!(["pane.zoom", {"pane_id": "w1:p1", "mode": "on"}]);
        let off = json!(["pane.zoom", {"pane_id": "w1:p1", "mode": "off"}]);
        // From the file list (or the half-screen preview): zoomed while
        // it plays, put back afterwards.
        for mode in [Mode::Filer, Mode::Preview] {
            app.mode = mode;
            app.zoom_for_video();
            app.sync_pane_zoom();
        }
        assert_eq!(
            sent(&fake),
            vec![on.clone(), off.clone(), on.clone(), off.clone()]
        );
        fake.requests.lock().unwrap().clear();
        // From the full-screen preview: it stays zoomed for the preview.
        app.layout.preview_fullscreen = true;
        app.sync_pane_zoom();
        app.zoom_for_video();
        app.sync_pane_zoom();
        assert_eq!(sent(&fake), vec![on.clone()]);
        // Closed later: unzoomed then.
        let _ = app.apply(Command::Back);
        app.sync_pane_zoom();
        assert_eq!(sent(&fake), vec![on, off]);
        assert!(app.message.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_pane_zoomed_before_a_video_stays_zoomed() {
        let Some(fake) = fake_herdr(false) else {
            return;
        };
        let (_dir, mut app) = app();
        app.agent.ade = Ade::Herdr(fake.env());
        app.zoom_for_video();
        app.sync_pane_zoom();
        let on = json!(["pane.zoom", {"pane_id": "w1:p1", "mode": "on"}]);
        assert_eq!(sent(&fake), vec![on]);
    }

    #[test]
    fn no_zoom_for_a_video_outside_the_tui_herdr() {
        let (_dir, mut app) = app();
        app.agent.ade = Ade::HerdrCore {
            terminal_id: "t1".into(),
        };
        app.zoom_for_video();
        assert_eq!(app.layout.pane_zoom, PaneZoom::default());
        assert!(app.message.is_none());
    }

    #[test]
    fn no_zoom_outside_the_tui_herdr() {
        let (_dir, mut app) = app();
        app.agent.ade = Ade::HerdrCore {
            terminal_id: "t1".into(),
        };
        app.layout.preview_fullscreen = true;
        app.mode = Mode::Preview;
        app.sync_pane_zoom();
        assert_eq!(app.layout.pane_zoom, PaneZoom::default());
        assert!(app.message.is_none());
    }
}
