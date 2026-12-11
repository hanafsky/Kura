//! Files dropped on kura and dragged between the panes.

use super::Command;
use crate::actions::target_paths;
use crate::app::App;
use crate::drop::{DropFrom, DropOffer};
use crate::mode::{Mode, PaneType};

impl App {
    /// Files dropped on kura and dragged between the panes.
    pub(super) fn apply_drops(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::OfferDrop(paths) if filer && !paths.is_empty() => {
                self.drag_hover = None;
                let to = self.active;
                self.mode = Mode::Drop {
                    offer: DropOffer {
                        paths,
                        from: DropFrom::Outside,
                        to,
                    },
                    selected: 0,
                };
            }
            Command::DragToPane { from } if filer => {
                self.drag_hover = None;
                // The preview hides the other pane, the destination.
                if self.text.preview.is_some() {
                    return;
                }
                if self.active != from {
                    self.switch_pane();
                }
                let paths = target_paths(self);
                if !paths.is_empty() {
                    let to = match from {
                        PaneType::Left => PaneType::Right,
                        PaneType::Right => PaneType::Left,
                    };
                    self.mode = Mode::Drop {
                        offer: DropOffer {
                            paths,
                            from: DropFrom::Pane(from),
                            to,
                        },
                        selected: 0,
                    };
                }
            }
            Command::DragToPane { .. } => self.drag_hover = None,
            Command::DragHover(pane) => self.drag_hover = pane.filter(|_| filer),
            Command::DropChoose(choice) => {
                // A key for a row this menu does not show does nothing.
                let shown = match &self.mode {
                    Mode::Drop { offer, .. } => offer.choices().contains(&choice),
                    _ => false,
                };
                if shown {
                    crate::actions::choose_drop(self, choice);
                }
            }
            Command::DropInto(pane) => {
                // The text preview hides the other pane.
                let hidden = self.text.preview.is_some() && pane != self.active;
                if let Mode::Drop { offer, .. } = &mut self.mode {
                    if offer.from == DropFrom::Outside && !hidden {
                        offer.to = pane;
                    }
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }
}
