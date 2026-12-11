//! The cursor, the pages and the widths of the panes.

use super::Command;
use crate::app::App;
use crate::compare::CompareBy;
use crate::copy_names::CopyAs;
use crate::fs_utils::SORT_MENU_ROWS;
use crate::mode::{Mode, PaneType};
use crate::text_view;

impl App {
    /// The cursor, the pages and the widths of the panes.
    pub(super) fn apply_moves(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::MoveDown(n) => self.move_by(n, true),
            Command::MoveUp(n) => self.move_by(n, false),
            Command::NarrowPane | Command::WidenPane => {
                // The left pane's share grows when the right one narrows.
                let grow_left =
                    matches!(cmd, Command::WidenPane) == (self.active == PaneType::Left);
                self.layout.pane_ratio = crate::mouse::clamp_ratio(if grow_left {
                    self.layout
                        .pane_ratio
                        .saturating_add(crate::mouse::RATIO_STEP)
                } else {
                    self.layout
                        .pane_ratio
                        .saturating_sub(crate::mouse::RATIO_STEP)
                });
            }
            Command::EqualPanes => self.layout.pane_ratio = crate::mouse::EQUAL_RATIO,
            Command::SetPaneRatio(ratio) => {
                self.layout.pane_ratio = crate::mouse::clamp_ratio(ratio);
            }
            Command::ClickPane { pane, row } if filer => {
                if self.active != pane {
                    self.switch_pane();
                }
                if let Some(row) = row {
                    let pane = self.current_pane_mut();
                    pane.selected = row.min(pane.items.len().saturating_sub(1));
                }
            }
            Command::SelectRow(row) => self.select_row(row),
            Command::ScrollPane { pane, rows, down } if filer => {
                if self.active == pane {
                    self.move_by(rows, down);
                } else {
                    let pane = match pane {
                        PaneType::Left => &mut self.left,
                        PaneType::Right => &mut self.right,
                    };
                    let last = pane.items.len().saturating_sub(1);
                    pane.selected = if down {
                        pane.selected.saturating_add(rows).min(last)
                    } else {
                        pane.selected.saturating_sub(rows)
                    };
                }
            }
            Command::PageDown(n) if matches!(self.mode, Mode::Preview) => {
                self.preview_page(n, true);
            }
            Command::PageUp(n) if matches!(self.mode, Mode::Preview) => self.preview_page(n, false),
            Command::PageDown(n) => self.scroll_pages(n, false, true),
            Command::PageUp(n) => self.scroll_pages(n, false, false),
            Command::HalfPageDown(n) => self.scroll_pages(n, true, true),
            Command::HalfPageUp(n) => self.scroll_pages(n, true, false),
            Command::GoTop => match &mut self.mode {
                Mode::Filer => self.current_pane_mut().selected = 0,
                Mode::Changes { selected, .. } => *selected = 0,
                Mode::MyChanges { selected, .. } => *selected = 0,
                Mode::Worktrees { selected, .. } => *selected = 0,
                Mode::Hosts { selected, .. } => *selected = 0,
                Mode::Dirs { selected, .. } => *selected = 0,
                Mode::Commands { selected } => *selected = 0,
                Mode::Compare { selected } => *selected = 0,
                Mode::Drop { selected, .. } | Mode::CopyNames { selected, .. } => *selected = 0,
                Mode::Help { selected, .. } => *selected = 0,
                Mode::Viewer { offset, at_end, .. } => {
                    *offset = 0;
                    *at_end = false;
                }
                Mode::Preview => self.preview_to_end(false),
                _ => {}
            },
            Command::GoBottom => match &mut self.mode {
                Mode::Filer => {
                    let pane = self.current_pane_mut();
                    pane.selected = pane.items.len().saturating_sub(1);
                }
                Mode::Changes { .. } => self.select_change(usize::MAX),
                Mode::MyChanges { items, selected } => *selected = items.len().saturating_sub(1),
                Mode::Worktrees { .. } => self.move_worktree_cursor(usize::MAX, true),
                Mode::Hosts { .. } => self.move_host_cursor(usize::MAX, true),
                Mode::Dirs { .. } => self.move_dir_cursor(usize::MAX, true),
                Mode::Commands { .. } => self.move_external_cursor(usize::MAX, true),
                Mode::Help { selected, rows, .. } => *selected = rows.len().saturating_sub(1),
                Mode::Compare { selected } => *selected = CompareBy::ALL.len() - 1,
                Mode::Drop { offer, selected } => *selected = offer.choices().len() - 1,
                Mode::CopyNames { selected, .. } => *selected = CopyAs::ROWS - 1,
                Mode::Preview => self.preview_to_end(true),
                Mode::Viewer {
                    offset,
                    doc,
                    at_end,
                    ..
                } => {
                    *at_end = true;
                    // The last wrapped row at the bottom of the screen; the
                    // draw limits the offset when the size is not known yet.
                    *offset = match self.text.viewer_size {
                        Some((w, h)) => text_view::max_offset(doc, w, h),
                        None => usize::MAX,
                    };
                }
                _ => {}
            },
            Command::MoveLeft if filer => match self.active {
                PaneType::Left => self.on_left(),
                PaneType::Right => self.switch_pane(),
            },
            Command::MoveRight if filer => match self.active {
                PaneType::Left => self.switch_pane(),
                PaneType::Right => self.on_left(),
            },
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// `MoveDown` / `MoveUp` in the current mode.
    /// [`Command::SelectRow`]: put the cursor of the current list on
    /// `row` (the last row if there are fewer).
    fn select_row(&mut self, row: usize) {
        match &mut self.mode {
            Mode::Changes { selected, .. }
            | Mode::MyChanges { selected, .. }
            | Mode::Worktrees { selected, .. }
            | Mode::Hosts { selected, .. }
            | Mode::Dirs { selected, .. }
            | Mode::Commands { selected }
            | Mode::Compare { selected }
            | Mode::Drop { selected, .. }
            | Mode::CopyNames { selected, .. }
            | Mode::Sort { selected }
            | Mode::SendTarget { selected, .. } => *selected = 0,
            _ => return,
        }
        self.move_by(row, true);
    }

    fn move_by(&mut self, n: usize, down: bool) {
        match &mut self.mode {
            Mode::Filer | Mode::Visual { .. } => {
                for _ in 0..n {
                    if down {
                        self.on_down();
                    } else {
                        self.on_up();
                    }
                }
                self.update_visual_marks();
            }
            Mode::Viewer {
                offset,
                doc,
                at_end,
                ..
            } => {
                *offset = if down {
                    offset.saturating_add(n)
                } else {
                    offset.saturating_sub(n)
                };
                if let Some((w, h)) = self.text.viewer_size {
                    *offset = text_view::clamp_offset(doc, w, h, *offset);
                }
                // At the end when one more row down would not move; only
                // counts the rows up to the screen (see `clamp_offset`).
                *at_end = down
                    && self.text.viewer_size.is_some_and(|(w, h)| {
                        text_view::clamp_offset(doc, w, h, offset.saturating_add(1)) == *offset
                    });
            }
            Mode::Preview => self.preview_step(n, down),
            Mode::Changes { .. } => self.move_change_cursor(n, down),
            Mode::MyChanges { items, selected } => {
                let last = items.len().saturating_sub(1);
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Worktrees { .. } => self.move_worktree_cursor(n, down),
            Mode::Hosts { .. } => self.move_host_cursor(n, down),
            Mode::Dirs { .. } => self.move_dir_cursor(n, down),
            Mode::Commands { .. } => self.move_external_cursor(n, down),
            Mode::SendTarget {
                selected, targets, ..
            } => {
                let len = targets.len().max(1);
                for _ in 0..n {
                    *selected = if down {
                        (*selected + 1) % len
                    } else {
                        (*selected + len - 1) % len
                    };
                }
            }
            Mode::Help { selected, rows, .. } => {
                let last = rows.len().saturating_sub(1);
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::CopyNames { selected, .. } => {
                let last = CopyAs::ROWS - 1;
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Drop { offer, selected } => {
                let last = offer.choices().len() - 1;
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Compare { selected } => {
                let last = CompareBy::ALL.len() - 1;
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Sort { selected } => {
                let len = SORT_MENU_ROWS;
                for _ in 0..n {
                    *selected = if down {
                        (*selected + 1) % len
                    } else {
                        (*selected + len - 1) % len
                    };
                }
            }
            _ => {}
        }
    }

    /// Page keys in the text viewer: scroll by `n` screens (or half
    /// screens) of the text area at the last draw, stopping at the end.
    /// In the file list and the agent changes list the cursor moves by `n`
    /// screens of rows.
    fn scroll_pages(&mut self, n: usize, half: bool, down: bool) {
        let height = match self.mode {
            Mode::Viewer { .. } => self.text.viewer_size.map(|(_, h)| h),
            Mode::Filer | Mode::Changes { .. } | Mode::MyChanges { .. } | Mode::Help { .. } => {
                self.layout.list_height
            }
            _ => None,
        };
        let Some(h) = height else {
            return;
        };
        let page = if half { (h / 2).max(1) } else { h.max(1) };
        self.move_by(n.saturating_mul(page as usize), down);
    }
}
