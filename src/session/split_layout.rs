use std::collections::{HashMap, HashSet};

use crate::config::{SavedViewportLayout, SavedViewportNode};
use crate::terminal::Direction;
use crate::theme::TAB_COLOR_COUNT;

const MIN_RATIO_MILLI: u16 = 50;
const MAX_RATIO_MILLI: u16 = 950;

/// Convert a normalized divider ratio in `(0.0, 1.0)` into clamped thousandths (`50..=950`).
pub fn ratio_to_milli(ratio: f64) -> Option<u16> {
    if !ratio.is_finite() || ratio <= 0.0 || ratio >= 1.0 {
        return None;
    }
    let milli = (ratio * 1000.0).round() as i64;
    Some(milli.clamp(i64::from(MIN_RATIO_MILLI), i64::from(MAX_RATIO_MILLI)) as u16)
}

/// Convert stored thousandths back to a normalized floating-point ratio (`0.05..=0.95`).
pub fn milli_to_ratio(milli: u16) -> f64 {
    f64::from(milli.clamp(MIN_RATIO_MILLI, MAX_RATIO_MILLI)) / 1000.0
}

/// Orientation for splitting the multi-session viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitOrientation {
    /// Side-by-side (left | right).
    Horizontal,
    /// Stacked (top / bottom).
    Vertical,
}

impl SplitOrientation {
    pub fn toggle(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Horizontal,
        }
    }
}

/// Target region when dragging a tab or split panel over a viewport slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

impl DropZone {
    /// Human-readable hint rendered inside the drag-and-drop preview overlay.
    pub fn label(self, is_existing_visible: bool) -> &'static str {
        match (self, is_existing_visible) {
            (Self::Left, false) => "Split Left",
            (Self::Right, false) => "Split Right",
            (Self::Top, false) => "Split Up",
            (Self::Bottom, false) => "Split Down",
            (Self::Center, false) => "Replace",
            (Self::Left, true) => "Move Left",
            (Self::Right, true) => "Move Right",
            (Self::Top, true) => "Move Up",
            (Self::Bottom, true) => "Move Down",
            (Self::Center, true) => "Swap",
        }
    }

    fn split_params(self) -> Option<(SplitOrientation, bool)> {
        match self {
            Self::Left => Some((SplitOrientation::Horizontal, true)),
            Self::Right => Some((SplitOrientation::Horizontal, false)),
            Self::Top => Some((SplitOrientation::Vertical, true)),
            Self::Bottom => Some((SplitOrientation::Vertical, false)),
            Self::Center => None,
        }
    }
}

/// Compute which drop zone `(x, y)` falls into inside a slot of size `(width, height)`.
///
/// The inner 50%×50% rectangle (`0.25..=0.75` on both axes) maps to [`DropZone::Center`].
/// Outside the center box, the nearest edge wins so corners split cleanly along the diagonals.
pub fn compute_drop_zone(x: f64, y: f64, width: f64, height: f64) -> DropZone {
    if width <= 0.0 || height <= 0.0 {
        return DropZone::Center;
    }

    let nx = (x / width).clamp(0.0, 1.0);
    let ny = (y / height).clamp(0.0, 1.0);

    if (0.25..=0.75).contains(&nx) && (0.25..=0.75).contains(&ny) {
        return DropZone::Center;
    }

    let dist_left = nx;
    let dist_right = 1.0 - nx;
    let dist_top = ny;
    let dist_bottom = 1.0 - ny;

    let min_dist = dist_left.min(dist_right).min(dist_top).min(dist_bottom);

    if (dist_left - min_dist).abs() < f64::EPSILON {
        DropZone::Left
    } else if (dist_right - min_dist).abs() < f64::EPSILON {
        DropZone::Right
    } else if (dist_top - min_dist).abs() < f64::EPSILON {
        DropZone::Top
    } else {
        DropZone::Bottom
    }
}

/// Quick layout presets for reorganizing currently visible split sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutPreset {
    /// Equal columns side-by-side (`A | B | C`).
    SideBySide,
    /// Equal rows stacked vertically (`A / B / C`).
    Stacked,
    /// Balanced 2D grid (e.g., 2×2 for 4 slots, 1 + 2 stacked for 3 slots).
    Grid,
    /// First slot as main left pane, remaining slots stacked vertically on the right.
    MainAndStack,
}

impl LayoutPreset {
    pub fn next(self) -> Self {
        match self {
            Self::SideBySide => Self::Stacked,
            Self::Stacked => Self::Grid,
            Self::Grid => Self::MainAndStack,
            Self::MainAndStack => Self::SideBySide,
        }
    }

    pub fn from_action_name(name: &str) -> Option<Self> {
        match name {
            "side-by-side" => Some(Self::SideBySide),
            "stacked" => Some(Self::Stacked),
            "grid" => Some(Self::Grid),
            "main-stack" => Some(Self::MainAndStack),
            _ => None,
        }
    }
}

/// Recursive binary tree describing which sessions are currently visible on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewportNode {
    Slot {
        slot_id: String,
        session_id: String,
    },
    Split {
        orientation: SplitOrientation,
        /// Optional saved divider position as thousandths of total size (`50..=950`).
        ratio_milli: Option<u16>,
        first: Box<ViewportNode>,
        second: Box<ViewportNode>,
    },
}

/// Outcome of selecting a session in the sidebar (IDE-style split model).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectOutcome {
    /// Session was already visible in a split slot; focus moved to that slot
    /// without rebuilding the widget layout.
    FocusedExisting,
    /// Viewport structure or slot contents changed and needs a rebuild/switch.
    Changed,
}

/// Outcome of opening a session in a new split slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitOutcome {
    /// Session was already visible in a slot; focus moved there instead of
    /// duplicating its widget.
    FocusedExisting,
    /// A new split slot was created (or the initial single slot was initialized).
    Rebuilt,
}

/// Outcome of dropping a session or panel onto a viewport slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropOutcome {
    /// Drop had no effect (e.g. self-drop or unknown target slot).
    NoOp,
    /// Viewport tree or slot assignments changed and needs a rebuild.
    Rebuilt,
}

impl ViewportNode {
    fn slot_count(&self) -> usize {
        match self {
            Self::Slot { .. } => 1,
            Self::Split { first, second, .. } => first.slot_count() + second.slot_count(),
        }
    }

    fn collect_session_ids(&self, out: &mut Vec<String>) {
        match self {
            Self::Slot { session_id, .. } => out.push(session_id.clone()),
            Self::Split { first, second, .. } => {
                first.collect_session_ids(out);
                second.collect_session_ids(out);
            }
        }
    }

    fn collect_slots(&self, out: &mut Vec<(String, String)>) {
        match self {
            Self::Slot { slot_id, session_id } => {
                out.push((slot_id.clone(), session_id.clone()));
            }
            Self::Split { first, second, .. } => {
                first.collect_slots(out);
                second.collect_slots(out);
            }
        }
    }

    fn find_slot_by_id(&self, target_slot: &str) -> Option<&str> {
        match self {
            Self::Slot { slot_id, session_id } if slot_id == target_slot => Some(session_id),
            Self::Slot { .. } => None,
            Self::Split { first, second, .. } => first
                .find_slot_by_id(target_slot)
                .or_else(|| second.find_slot_by_id(target_slot)),
        }
    }

    fn find_slot_for_session(&self, target_session: &str) -> Option<&str> {
        match self {
            Self::Slot { slot_id, session_id } if session_id == target_session => Some(slot_id),
            Self::Slot { .. } => None,
            Self::Split { first, second, .. } => first
                .find_slot_for_session(target_session)
                .or_else(|| second.find_slot_for_session(target_session)),
        }
    }

    fn contains_slot(&self, target_slot: &str) -> bool {
        self.find_slot_by_id(target_slot).is_some()
    }

    fn first_slot_id(&self) -> &str {
        match self {
            Self::Slot { slot_id, .. } => slot_id,
            Self::Split { first, .. } => first.first_slot_id(),
        }
    }

    fn last_slot_id(&self) -> &str {
        match self {
            Self::Slot { slot_id, .. } => slot_id,
            Self::Split { second, .. } => second.last_slot_id(),
        }
    }

    fn replace_slot_session(&mut self, target_slot: &str, new_session_id: &str) -> bool {
        match self {
            Self::Slot { slot_id, session_id } if slot_id == target_slot => {
                *session_id = new_session_id.to_string();
                true
            }
            Self::Slot { .. } => false,
            Self::Split { first, second, .. } => {
                first.replace_slot_session(target_slot, new_session_id)
                    || second.replace_slot_session(target_slot, new_session_id)
            }
        }
    }

    fn split_slot_positioned(
        &mut self,
        target_slot: &str,
        orientation: SplitOrientation,
        place_first: bool,
        new_slot: Self,
    ) -> bool {
        match self {
            Self::Slot { slot_id, session_id } if slot_id == target_slot => {
                let old_slot = Self::Slot {
                    slot_id: std::mem::take(slot_id),
                    session_id: std::mem::take(session_id),
                };
                let (first, second) = if place_first {
                    (new_slot, old_slot)
                } else {
                    (old_slot, new_slot)
                };
                *self = Self::Split {
                    orientation,
                    ratio_milli: None,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                true
            }
            Self::Slot { .. } => false,
            Self::Split { first, second, .. } => {
                if first.contains_slot(target_slot) {
                    first.split_slot_positioned(target_slot, orientation, place_first, new_slot)
                } else {
                    second.split_slot_positioned(target_slot, orientation, place_first, new_slot)
                }
            }
        }
    }

    /// Remove `target_slot` from a Split node and promote its sibling.
    /// Returns `(removed_slot, next_focus_slot_id)`.
    fn extract_slot(&mut self, target_slot: &str) -> Option<(Self, String)> {
        let Self::Split { first, second, .. } = self else {
            return None;
        };

        if matches!(**first, Self::Slot { ref slot_id, .. } if slot_id == target_slot) {
            let old = std::mem::replace(
                self,
                Self::Slot {
                    slot_id: String::new(),
                    session_id: String::new(),
                },
            );
            let Self::Split { first, second, .. } = old else { unreachable!() };
            let next_focus = second.first_slot_id().to_string();
            *self = *second;
            return Some((*first, next_focus));
        }

        if matches!(**second, Self::Slot { ref slot_id, .. } if slot_id == target_slot) {
            let old = std::mem::replace(
                self,
                Self::Slot {
                    slot_id: String::new(),
                    session_id: String::new(),
                },
            );
            let Self::Split { first, second, .. } = old else { unreachable!() };
            let next_focus = first.first_slot_id().to_string();
            *self = *first;
            return Some((*second, next_focus));
        }

        if first.contains_slot(target_slot) {
            first.extract_slot(target_slot)
        } else if second.contains_slot(target_slot) {
            second.extract_slot(target_slot)
        } else {
            None
        }
    }

    fn swap_slots_inner(&mut self, id_a: &str, sess_a: &str, id_b: &str, sess_b: &str) {
        match self {
            Self::Slot { slot_id, session_id } => {
                if slot_id == id_a {
                    *slot_id = id_b.to_string();
                    *session_id = sess_b.to_string();
                } else if slot_id == id_b {
                    *slot_id = id_a.to_string();
                    *session_id = sess_a.to_string();
                }
            }
            Self::Split { first, second, .. } => {
                first.swap_slots_inner(id_a, sess_a, id_b, sess_b);
                second.swap_slots_inner(id_a, sess_a, id_b, sess_b);
            }
        }
    }

    fn toggle_parent_orientation(&mut self, target_slot: &str) -> bool {
        let Self::Split { orientation, ratio_milli, first, second } = self else {
            return false;
        };

        let is_direct_child =
            matches!(**first, Self::Slot { ref slot_id, .. } if slot_id == target_slot)
                || matches!(**second, Self::Slot { ref slot_id, .. } if slot_id == target_slot);

        if is_direct_child {
            *orientation = orientation.toggle();
            *ratio_milli = None;
            return true;
        }

        if first.contains_slot(target_slot) {
            first.toggle_parent_orientation(target_slot)
        } else if second.contains_slot(target_slot) {
            second.toggle_parent_orientation(target_slot)
        } else {
            false
        }
    }

    fn find_neighbor(&self, focused_slot: &str, direction: Direction) -> Option<String> {
        let (matching_orient, toward_second) = match direction {
            Direction::Left => (SplitOrientation::Horizontal, false),
            Direction::Right => (SplitOrientation::Horizontal, true),
            Direction::Up => (SplitOrientation::Vertical, false),
            Direction::Down => (SplitOrientation::Vertical, true),
        };

        self.find_neighbor_inner(focused_slot, matching_orient, toward_second)
    }

    fn find_neighbor_inner(
        &self,
        focused_slot: &str,
        matching_orient: SplitOrientation,
        toward_second: bool,
    ) -> Option<String> {
        let Self::Split { orientation, first, second, .. } = self else {
            return None;
        };

        if *orientation == matching_orient {
            if toward_second && first.contains_slot(focused_slot) {
                return Some(second.first_slot_id().to_string());
            }
            if !toward_second && second.contains_slot(focused_slot) {
                return Some(first.last_slot_id().to_string());
            }
        }

        if first.contains_slot(focused_slot) {
            first.find_neighbor_inner(focused_slot, matching_orient, toward_second)
        } else {
            second.find_neighbor_inner(focused_slot, matching_orient, toward_second)
        }
    }

    fn build_balanced(slots: &[(String, String)], orientation: SplitOrientation) -> Option<Self> {
        match slots {
            [] => None,
            [(slot_id, session_id)] => Some(Self::Slot {
                slot_id: slot_id.clone(),
                session_id: session_id.clone(),
            }),
            _ => {
                let mid = slots.len() / 2;
                let first = Self::build_balanced(&slots[..mid], orientation)?;
                let second = Self::build_balanced(&slots[mid..], orientation)?;
                Some(Self::Split {
                    orientation,
                    ratio_milli: None,
                    first: Box::new(first),
                    second: Box::new(second),
                })
            }
        }
    }

    fn build_balanced_nodes(nodes: Vec<Self>, orientation: SplitOrientation) -> Option<Self> {
        let len = nodes.len();
        match len {
            0 => None,
            1 => nodes.into_iter().next(),
            _ => {
                let mid = len / 2;
                let mut iter = nodes.into_iter();
                let left: Vec<Self> = iter.by_ref().take(mid).collect();
                let right: Vec<Self> = iter.collect();
                let first = Self::build_balanced_nodes(left, orientation)?;
                let second = Self::build_balanced_nodes(right, orientation)?;
                Some(Self::Split {
                    orientation,
                    ratio_milli: None,
                    first: Box::new(first),
                    second: Box::new(second),
                })
            }
        }
    }

    fn build_preset(slots: &[(String, String)], preset: LayoutPreset) -> Option<Self> {
        if slots.len() < 2 {
            return Self::build_balanced(slots, SplitOrientation::Horizontal);
        }

        match preset {
            LayoutPreset::SideBySide => Self::build_balanced(slots, SplitOrientation::Horizontal),
            LayoutPreset::Stacked => Self::build_balanced(slots, SplitOrientation::Vertical),
            LayoutPreset::MainAndStack => {
                let main = Self::Slot {
                    slot_id: slots[0].0.clone(),
                    session_id: slots[0].1.clone(),
                };
                let stack = Self::build_balanced(&slots[1..], SplitOrientation::Vertical)?;
                Some(Self::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio_milli: None,
                    first: Box::new(main),
                    second: Box::new(stack),
                })
            }
            LayoutPreset::Grid => match slots.len() {
                2 => Self::build_balanced(slots, SplitOrientation::Horizontal),
                3 => Self::build_preset(slots, LayoutPreset::MainAndStack),
                n => {
                    let row_count = (n as f64).sqrt().floor().max(2.0) as usize;
                    let base = n / row_count;
                    let extra = n % row_count;
                    let mut rows = Vec::with_capacity(row_count);
                    let mut offset = 0;
                    for r in 0..row_count {
                        let size = base + usize::from(r < extra);
                        if let Some(row_node) = Self::build_balanced(
                            &slots[offset..offset + size],
                            SplitOrientation::Horizontal,
                        ) {
                            rows.push(row_node);
                        }
                        offset += size;
                    }
                    Self::build_balanced_nodes(rows, SplitOrientation::Vertical)
                }
            },
        }
    }

    fn apply_ratios(&mut self, live_ratios: &HashMap<Vec<bool>, u16>, path: &mut Vec<bool>) {
        if let Self::Split { ratio_milli, first, second, .. } = self {
            if let Some(&milli) = live_ratios.get(path) {
                *ratio_milli = Some(milli.clamp(MIN_RATIO_MILLI, MAX_RATIO_MILLI));
            }
            path.push(false);
            first.apply_ratios(live_ratios, path);
            path.pop();
            path.push(true);
            second.apply_ratios(live_ratios, path);
            path.pop();
        }
    }

    fn to_saved(
        &self,
        session_indices: &HashMap<&str, usize>,
        slot_colors: &HashMap<String, usize>,
        live_ratios: &HashMap<Vec<bool>, u16>,
        path: &mut Vec<bool>,
    ) -> Option<SavedViewportNode> {
        match self {
            Self::Slot { slot_id, session_id } => {
                let &session_index = session_indices.get(session_id.as_str())?;
                Some(SavedViewportNode::Slot {
                    session_index,
                    color_index: slot_colors.get(slot_id).copied(),
                })
            }
            Self::Split { orientation, ratio_milli, first, second } => {
                let effective_milli = live_ratios.get(path).copied().or(*ratio_milli);

                path.push(false);
                let saved_first = first.to_saved(session_indices, slot_colors, live_ratios, path);
                path.pop();

                path.push(true);
                let saved_second = second.to_saved(session_indices, slot_colors, live_ratios, path);
                path.pop();

                match (saved_first, saved_second) {
                    (Some(f), Some(s)) => Some(SavedViewportNode::Split {
                        orientation: match orientation {
                            SplitOrientation::Horizontal => "horizontal".to_string(),
                            SplitOrientation::Vertical => "vertical".to_string(),
                        },
                        ratio: effective_milli.map(milli_to_ratio),
                        first: Box::new(f),
                        second: Box::new(s),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }
}

/// Tracks the visible multi-session split layout, active slot focus,
/// and dynamic split-only palette color assignments.
#[derive(Debug, Default)]
pub struct SessionSplitLayout {
    root: Option<ViewportNode>,
    focused_slot_id: Option<String>,
    next_slot_seq: u64,
    /// Dynamic palette index (`0..TAB_COLOR_COUNT`) assigned per active slot,
    /// populated ONLY while `is_split()` is true.
    slot_colors: HashMap<String, usize>,
    last_preset: Option<LayoutPreset>,
}

impl SessionSplitLayout {
    pub fn new() -> Self {
        Self::default()
    }

    fn allocate_slot_id(&mut self) -> String {
        self.next_slot_seq += 1;
        format!("slot-{}", self.next_slot_seq)
    }

    fn allocate_color_index(&self) -> usize {
        let mut counts = [0usize; TAB_COLOR_COUNT];
        for &idx in self.slot_colors.values() {
            counts[idx % TAB_COLOR_COUNT] += 1;
        }
        counts
            .iter()
            .enumerate()
            .min_by_key(|&(i, &count)| (count, i))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    /// Reconcile `slot_colors` with the current viewport tree:
    /// - Single-session mode (`!is_split()`): clears all split colors.
    /// - Split mode: retains existing slot colors (stability), drops closed slots,
    ///   and assigns the lowest free color index to any newly visible slot.
    fn sync_slot_colors(&mut self) {
        if !self.is_split() {
            self.slot_colors.clear();
            return;
        }

        let mut live_slots = Vec::new();
        if let Some(ref root) = self.root {
            root.collect_slots(&mut live_slots);
        }

        self.slot_colors
            .retain(|slot_id, _| live_slots.iter().any(|(id, _)| id == slot_id));

        for (slot_id, _) in live_slots {
            if !self.slot_colors.contains_key(&slot_id) {
                let color = self.allocate_color_index();
                self.slot_colors.insert(slot_id, color);
            }
        }
    }

    pub fn root(&self) -> Option<&ViewportNode> {
        self.root.as_ref()
    }

    pub fn focused_slot_id(&self) -> Option<&str> {
        self.focused_slot_id.as_deref()
    }

    pub fn root_slot_id(&self) -> Option<&str> {
        self.root.as_ref().map(|r| r.first_slot_id())
    }

    pub fn is_split(&self) -> bool {
        self.root.as_ref().is_some_and(|r| r.slot_count() > 1)
    }

    pub fn visible_session_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(ref root) = self.root {
            root.collect_session_ids(&mut ids);
        }
        ids
    }

    /// Return the dynamically assigned split palette index for `slot_id`,
    /// or `None` when not in split mode.
    pub fn slot_color(&self, slot_id: &str) -> Option<usize> {
        self.slot_colors.get(slot_id).copied()
    }

    /// Return the dynamically assigned split palette index for `session_id`,
    /// or `None` when not visible in split mode.
    pub fn session_color(&self, session_id: &str) -> Option<usize> {
        let slot_id = self.find_slot_for_session(session_id)?;
        self.slot_color(slot_id)
    }

    /// Map every currently split-visible `session_id` to its palette color index.
    /// Empty when not in split mode (`!is_split()`).
    pub fn visible_session_colors(&self) -> HashMap<String, usize> {
        if !self.is_split() {
            return HashMap::new();
        }

        let mut slots = Vec::new();
        if let Some(ref root) = self.root {
            root.collect_slots(&mut slots);
        }

        slots
            .into_iter()
            .filter_map(|(slot_id, session_id)| {
                self.slot_colors
                    .get(&slot_id)
                    .copied()
                    .map(|color| (session_id, color))
            })
            .collect()
    }

    /// Next palette index that would be assigned to a newly added split slot.
    pub fn next_free_color(&self) -> usize {
        if !self.is_split() {
            // Entering split assigns color 0 to the existing slot and 1 to the incoming one.
            return 1 % TAB_COLOR_COUNT;
        }
        self.allocate_color_index()
    }

    pub fn find_slot_for_session(&self, session_id: &str) -> Option<&str> {
        self.root
            .as_ref()
            .and_then(|r| r.find_slot_for_session(session_id))
    }

    pub fn contains_session(&self, session_id: &str) -> bool {
        self.find_slot_for_session(session_id).is_some()
    }

    pub fn focused_session_id(&self) -> Option<&str> {
        let root = self.root.as_ref()?;
        let slot_id = self.focused_slot_id.as_deref()?;
        root.find_slot_by_id(slot_id)
    }

    /// Select a session (IDE split model):
    /// - If the session is already visible in a split slot, move focus to that slot.
    /// - Otherwise, display the session in the currently focused slot (preserving all other splits
    ///   and inheriting the focused slot's color).
    pub fn select_session(&mut self, session_id: &str) -> SelectOutcome {
        if self.root.is_none() {
            let slot_id = self.allocate_slot_id();
            self.root = Some(ViewportNode::Slot {
                slot_id: slot_id.clone(),
                session_id: session_id.to_string(),
            });
            self.focused_slot_id = Some(slot_id);
            self.sync_slot_colors();
            return SelectOutcome::Changed;
        }

        if let Some(existing_slot) = self
            .root
            .as_ref()
            .and_then(|r| r.find_slot_for_session(session_id))
            .map(String::from)
        {
            self.focused_slot_id = Some(existing_slot);
            return SelectOutcome::FocusedExisting;
        }

        let target_slot = self
            .focused_slot_id
            .clone()
            .or_else(|| self.root.as_ref().map(|r| r.first_slot_id().to_string()));

        if let (Some(root), Some(slot_id)) = (self.root.as_mut(), target_slot) {
            root.replace_slot_session(&slot_id, session_id);
            self.focused_slot_id = Some(slot_id);
        }

        self.sync_slot_colors();
        SelectOutcome::Changed
    }

    /// Open `session_id` alongside the currently focused slot.
    /// If `session_id` is already visible, focuses its existing slot instead of duplicating it.
    pub fn split_with_session(
        &mut self,
        session_id: &str,
        orientation: SplitOrientation,
    ) -> SplitOutcome {
        if self.root.is_none() {
            self.select_session(session_id);
            return SplitOutcome::Rebuilt;
        }

        if let Some(existing_slot) = self
            .root
            .as_ref()
            .and_then(|r| r.find_slot_for_session(session_id))
            .map(String::from)
        {
            self.focused_slot_id = Some(existing_slot);
            return SplitOutcome::FocusedExisting;
        }

        let target_slot = self
            .focused_slot_id
            .clone()
            .unwrap_or_else(|| self.root.as_ref().unwrap().first_slot_id().to_string());

        let new_slot_id = self.allocate_slot_id();
        let new_slot = ViewportNode::Slot {
            slot_id: new_slot_id.clone(),
            session_id: session_id.to_string(),
        };

        if let Some(root) = self.root.as_mut()
            && root.split_slot_positioned(&target_slot, orientation, false, new_slot)
        {
            self.focused_slot_id = Some(new_slot_id);
            self.last_preset = None;
            self.sync_slot_colors();
        }

        SplitOutcome::Rebuilt
    }

    /// Check whether dropping `dragged_session_id` onto `target_slot_id` at `zone`
    /// will perform a meaningful layout change.
    pub fn can_drop_session_on_slot(
        &self,
        dragged_session_id: &str,
        target_slot_id: &str,
        _zone: DropZone,
    ) -> bool {
        let Some(ref root) = self.root else {
            return false;
        };

        if !root.contains_slot(target_slot_id) {
            return false;
        }

        if root.find_slot_for_session(dragged_session_id) == Some(target_slot_id) {
            return false;
        }

        true
    }

    /// Apply an IDE-style drop of `dragged_session_id` onto `target_slot_id` at `zone`:
    /// - Hidden session + edge zone: splits `target_slot_id` in that direction.
    /// - Hidden session + center: replaces `target_slot_id` (inheriting its color).
    /// - Already-visible session + edge zone: moves that slot to split `target_slot_id`
    ///   in that direction (preserving its `slot_id` and color).
    /// - Already-visible session + center: swaps the two slots (preserving each slot's color).
    pub fn drop_session_on_slot(
        &mut self,
        dragged_session_id: &str,
        target_slot_id: &str,
        zone: DropZone,
    ) -> DropOutcome {
        if !self.can_drop_session_on_slot(dragged_session_id, target_slot_id, zone) {
            return DropOutcome::NoOp;
        }

        let source_slot_id = self
            .root
            .as_ref()
            .and_then(|r| r.find_slot_for_session(dragged_session_id))
            .map(String::from);

        match (source_slot_id, zone.split_params()) {
            // Dragged session is already visible in another slot, dropped on Center -> Swap
            (Some(source_id), None) => {
                let target_session = self
                    .root
                    .as_ref()
                    .and_then(|r| r.find_slot_by_id(target_slot_id))
                    .map(String::from);

                let Some(target_session) = target_session else {
                    return DropOutcome::NoOp;
                };

                if let Some(root) = self.root.as_mut() {
                    root.swap_slots_inner(
                        &source_id,
                        dragged_session_id,
                        target_slot_id,
                        &target_session,
                    );
                }

                self.focused_slot_id = Some(source_id);
                self.sync_slot_colors();
                DropOutcome::Rebuilt
            }

            // Dragged session is already visible in another slot, dropped on an edge -> Move
            (Some(source_id), Some((orientation, place_first))) => {
                let Some(root) = self.root.as_mut() else {
                    return DropOutcome::NoOp;
                };

                let Some((extracted_slot, _)) = root.extract_slot(&source_id) else {
                    return DropOutcome::NoOp;
                };

                if !root.split_slot_positioned(
                    target_slot_id,
                    orientation,
                    place_first,
                    extracted_slot,
                ) {
                    return DropOutcome::NoOp;
                }

                self.focused_slot_id = Some(source_id);
                self.last_preset = None;
                self.sync_slot_colors();
                DropOutcome::Rebuilt
            }

            // Dragged session is NOT currently visible, dropped on Center -> Replace slot
            (None, None) => {
                if let Some(root) = self.root.as_mut() {
                    root.replace_slot_session(target_slot_id, dragged_session_id);
                }
                self.focused_slot_id = Some(target_slot_id.to_string());
                self.sync_slot_colors();
                DropOutcome::Rebuilt
            }

            // Dragged session is NOT currently visible, dropped on an edge -> Split slot
            (None, Some((orientation, place_first))) => {
                let new_slot_id = self.allocate_slot_id();
                let new_slot = ViewportNode::Slot {
                    slot_id: new_slot_id.clone(),
                    session_id: dragged_session_id.to_string(),
                };

                if let Some(root) = self.root.as_mut()
                    && root.split_slot_positioned(target_slot_id, orientation, place_first, new_slot)
                {
                    self.focused_slot_id = Some(new_slot_id);
                    self.last_preset = None;
                    self.sync_slot_colors();
                    return DropOutcome::Rebuilt;
                }

                DropOutcome::NoOp
            }
        }
    }

    /// Flip the orientation (`Horizontal <-> Vertical`) of the immediate split parent
    /// containing `slot_id`. Returns `true` if the layout changed.
    pub fn toggle_split_orientation_for_slot(&mut self, slot_id: &str) -> bool {
        if !self.is_split() {
            return false;
        }

        let changed = self
            .root
            .as_mut()
            .is_some_and(|r| r.toggle_parent_orientation(slot_id));

        if changed {
            self.last_preset = None;
        }
        changed
    }

    /// Flip the orientation (`Horizontal <-> Vertical`) of the immediate split parent
    /// containing the currently focused slot.
    pub fn toggle_focused_split_orientation(&mut self) -> bool {
        let Some(focused) = self.focused_slot_id.clone() else {
            return false;
        };
        self.toggle_split_orientation_for_slot(&focused)
    }

    /// Reorganize all currently visible split slots into `preset`, preserving
    /// their `slot_id`s, focus, and palette colors.
    pub fn apply_layout_preset(&mut self, preset: LayoutPreset) -> bool {
        if !self.is_split() {
            return false;
        }

        let mut slots = Vec::new();
        if let Some(ref root) = self.root {
            root.collect_slots(&mut slots);
        }

        let Some(new_root) = ViewportNode::build_preset(&slots, preset) else {
            return false;
        };

        let changed = self.root.as_ref() != Some(&new_root);
        self.root = Some(new_root);
        self.last_preset = Some(preset);
        self.sync_slot_colors();
        changed
    }

    /// Cycle through layout presets (`SideBySide -> Stacked -> Grid -> MainAndStack`).
    pub fn cycle_layout_preset(&mut self) -> Option<LayoutPreset> {
        if !self.is_split() {
            return None;
        }

        let start = self.last_preset.map(LayoutPreset::next).unwrap_or(LayoutPreset::SideBySide);
        let mut candidate = start;
        for _ in 0..4 {
            if self.apply_layout_preset(candidate) {
                return Some(candidate);
            }
            candidate = candidate.next();
        }
        None
    }

    /// Update focus to the slot displaying `session_id`, if visible.
    /// Returns true if the focused slot changed.
    pub fn focus_session(&mut self, session_id: &str) -> bool {
        let Some(slot_id) = self
            .root
            .as_ref()
            .and_then(|r| r.find_slot_for_session(session_id))
            .map(String::from)
        else {
            return false;
        };

        if self.focused_slot_id.as_deref() == Some(slot_id.as_str()) {
            return false;
        }

        self.focused_slot_id = Some(slot_id);
        true
    }

    /// Close a split slot without destroying its session.
    /// Returns the new focused session ID, or `None` if not currently split.
    pub fn close_slot(&mut self, slot_id: &str) -> Option<String> {
        if !self.is_split() {
            return None;
        }

        let root = self.root.as_mut()?;
        let (_, next_slot) = root.extract_slot(slot_id)?;

        if self.focused_slot_id.as_deref() == Some(slot_id)
            || !self
                .focused_slot_id
                .as_deref()
                .is_some_and(|id| self.root.as_ref().is_some_and(|r| r.contains_slot(id)))
        {
            self.focused_slot_id = Some(next_slot);
        }

        self.last_preset = None;
        self.sync_slot_colors();
        self.focused_session_id().map(String::from)
    }

    /// Close the currently focused split slot without destroying its session.
    pub fn close_focused_slot(&mut self) -> Option<String> {
        let focused = self.focused_slot_id.clone()?;
        self.close_slot(&focused)
    }

    /// Handle a session being permanently destroyed.
    /// If visible in a split, removes its slot and promotes its sibling.
    /// If it was the sole visible slot, switches to `fallback_session_id` (or clears the layout).
    pub fn remove_session(
        &mut self,
        session_id: &str,
        fallback_session_id: Option<&str>,
    ) -> Option<String> {
        let Some(slot_id) = self
            .root
            .as_ref()
            .and_then(|r| r.find_slot_for_session(session_id))
            .map(String::from)
        else {
            return self.focused_session_id().map(String::from);
        };

        if self.is_split() {
            return self.close_slot(&slot_id);
        }

        match fallback_session_id {
            Some(fallback) => {
                if let Some(root) = self.root.as_mut() {
                    root.replace_slot_session(&slot_id, fallback);
                }
                self.focused_slot_id = Some(slot_id);
                self.sync_slot_colors();
                Some(fallback.to_string())
            }
            None => {
                self.root = None;
                self.focused_slot_id = None;
                self.slot_colors.clear();
                self.last_preset = None;
                None
            }
        }
    }

    /// Navigate from the focused slot to an adjacent slot in `direction`.
    /// Returns the target session ID if a neighbor exists.
    pub fn navigate(&mut self, direction: Direction) -> Option<String> {
        let root = self.root.as_ref()?;
        let focused = self.focused_slot_id.as_deref()?;
        let target_slot = root.find_neighbor(focused, direction)?;
        let target_session = root.find_slot_by_id(&target_slot)?.to_string();
        self.focused_slot_id = Some(target_slot);
        Some(target_session)
    }

    /// Store live GTK `Paned` divider ratios on the matching `Split` nodes so they
    /// survive widget rebuilds (e.g. replacing a tab in a slot) and serialization.
    pub fn update_ratios(&mut self, live_ratios: &HashMap<Vec<bool>, u16>) {
        if let Some(ref mut root) = self.root {
            let mut path = Vec::new();
            root.apply_ratios(live_ratios, &mut path);
        }
    }

    /// Serialize the current multi-session split layout for persistence in `sessions.json`.
    /// Returns `None` when not in split mode (`!is_split()`).
    pub fn to_saved(
        &self,
        session_indices: &HashMap<&str, usize>,
        live_ratios: &HashMap<Vec<bool>, u16>,
    ) -> Option<SavedViewportLayout> {
        if !self.is_split() {
            return None;
        }

        let root = self.root.as_ref()?;
        let mut path = Vec::new();
        let saved_root = root.to_saved(session_indices, &self.slot_colors, live_ratios, &mut path)?;

        // Only persist if at least 2 valid sessions survived into the saved tree
        if matches!(saved_root, SavedViewportNode::Slot { .. }) {
            return None;
        }

        let focused_session_index = self
            .focused_session_id()
            .and_then(|sid| session_indices.get(sid).copied());

        Some(SavedViewportLayout {
            root: saved_root,
            focused_session_index,
        })
    }

    /// Restore a multi-session split layout from `sessions.json`, mapping saved
    /// session indices onto newly created runtime `session_ids`.
    ///
    /// Invalid or duplicate session indices are safely pruned. Returns `true` if a
    /// valid split layout (2+ sessions) was restored; `false` leaves state untouched.
    pub fn restore_from_saved(
        &mut self,
        saved: &SavedViewportLayout,
        session_ids: &[String],
    ) -> bool {
        let mut seen_sessions = HashSet::new();
        let mut restored_colors: HashMap<String, usize> = HashMap::new();
        let mut used_colors = HashSet::new();

        let Some(restored_root) = self.build_node_from_saved(
            &saved.root,
            session_ids,
            &mut seen_sessions,
            &mut restored_colors,
            &mut used_colors,
        ) else {
            return false;
        };

        if restored_root.slot_count() < 2 {
            return false;
        }

        let focused_slot = saved
            .focused_session_index
            .and_then(|idx| session_ids.get(idx))
            .and_then(|sid| restored_root.find_slot_for_session(sid))
            .map(String::from)
            .unwrap_or_else(|| restored_root.first_slot_id().to_string());

        self.root = Some(restored_root);
        self.focused_slot_id = Some(focused_slot);
        self.slot_colors = restored_colors;
        self.last_preset = None;
        self.sync_slot_colors();
        true
    }

    fn build_node_from_saved(
        &mut self,
        node: &SavedViewportNode,
        session_ids: &[String],
        seen_sessions: &mut HashSet<usize>,
        restored_colors: &mut HashMap<String, usize>,
        used_colors: &mut HashSet<usize>,
    ) -> Option<ViewportNode> {
        match node {
            SavedViewportNode::Slot { session_index, color_index } => {
                let sid = session_ids.get(*session_index)?;
                if !seen_sessions.insert(*session_index) {
                    return None;
                }
                let slot_id = self.allocate_slot_id();
                if let Some(c) = color_index {
                    let normalized = c % TAB_COLOR_COUNT;
                    if used_colors.insert(normalized) {
                        restored_colors.insert(slot_id.clone(), normalized);
                    }
                }
                Some(ViewportNode::Slot {
                    slot_id,
                    session_id: sid.clone(),
                })
            }
            SavedViewportNode::Split { orientation, ratio, first, second } => {
                let first_node = self.build_node_from_saved(
                    first,
                    session_ids,
                    seen_sessions,
                    restored_colors,
                    used_colors,
                );
                let second_node = self.build_node_from_saved(
                    second,
                    session_ids,
                    seen_sessions,
                    restored_colors,
                    used_colors,
                );

                match (first_node, second_node) {
                    (Some(f), Some(s)) => Some(ViewportNode::Split {
                        orientation: if orientation == "horizontal" {
                            SplitOrientation::Horizontal
                        } else {
                            SplitOrientation::Vertical
                        },
                        ratio_milli: ratio.and_then(ratio_to_milli),
                        first: Box::new(f),
                        second: Box::new(s),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn single_session_select_and_replace() {
        let mut layout = SessionSplitLayout::new();
        assert!(!layout.is_split());
        assert_eq!(layout.focused_session_id(), None);
        assert!(layout.visible_session_colors().is_empty());

        assert_eq!(layout.select_session("s1"), SelectOutcome::Changed);
        assert!(!layout.is_split());
        assert_eq!(layout.focused_session_id(), Some("s1"));
        assert_eq!(layout.visible_session_ids(), vec!["s1"]);
        assert_eq!(layout.session_color("s1"), None);
        assert!(layout.visible_session_colors().is_empty());

        // Selecting same session focuses existing without rebuild
        assert_eq!(layout.select_session("s1"), SelectOutcome::FocusedExisting);

        // Selecting another session replaces single slot
        assert_eq!(layout.select_session("s2"), SelectOutcome::Changed);
        assert_eq!(layout.focused_session_id(), Some("s2"));
        assert_eq!(layout.visible_session_ids(), vec!["s2"]);
        assert!(layout.visible_session_colors().is_empty());
    }

    #[test]
    fn split_ide_model_keeps_other_slots_and_avoids_duplicates() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");

        // Open s2 side by side
        assert_eq!(
            layout.split_with_session("s2", SplitOrientation::Horizontal),
            SplitOutcome::Rebuilt
        );
        assert!(layout.is_split());
        assert_eq!(layout.visible_session_ids(), vec!["s1", "s2"]);
        assert_eq!(layout.focused_session_id(), Some("s2"));

        // Splitting with already-visible s1 just focuses s1 instead of duplicating
        assert_eq!(
            layout.split_with_session("s1", SplitOrientation::Horizontal),
            SplitOutcome::FocusedExisting
        );
        assert_eq!(layout.visible_session_ids(), vec!["s1", "s2"]);
        assert_eq!(layout.focused_session_id(), Some("s1"));

        // Clicking s3 in sidebar replaces the focused slot (s1), keeping s2 open
        assert_eq!(layout.select_session("s3"), SelectOutcome::Changed);
        assert_eq!(layout.visible_session_ids(), vec!["s3", "s2"]);
        assert_eq!(layout.focused_session_id(), Some("s3"));

        // Clicking already-visible s2 just focuses s2
        assert_eq!(layout.select_session("s2"), SelectOutcome::FocusedExisting);
        assert_eq!(layout.visible_session_ids(), vec!["s3", "s2"]);
        assert_eq!(layout.focused_session_id(), Some("s2"));
    }

    #[test]
    fn dynamic_colors_only_in_split_with_zero_collisions_and_stable_inheritance() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        assert!(layout.visible_session_colors().is_empty());

        // Entering split assigns 0 to existing slot and 1 to new slot
        layout.split_with_session("s2", SplitOrientation::Horizontal);
        assert_eq!(layout.session_color("s1"), Some(0));
        assert_eq!(layout.session_color("s2"), Some(1));

        // Open 6 more sessions (total 8): every slot gets a unique color in 0..8
        for i in 3..=8 {
            layout.split_with_session(&format!("s{i}"), SplitOrientation::Horizontal);
        }
        let colors = layout.visible_session_colors();
        assert_eq!(colors.len(), 8);
        let unique: HashSet<usize> = colors.values().copied().collect();
        assert_eq!(unique.len(), 8);

        // Close s2 (which had color 1): remaining slots keep their colors, color 1 is freed
        let s2_slot = layout.find_slot_for_session("s2").unwrap().to_string();
        let s3_color_before = layout.session_color("s3");
        layout.close_slot(&s2_slot);
        assert_eq!(layout.session_color("s2"), None);
        assert_eq!(layout.session_color("s3"), s3_color_before);

        // Opening s9 reuses the lowest free color (1)
        layout.split_with_session("s9", SplitOrientation::Vertical);
        assert_eq!(layout.session_color("s9"), Some(1));

        // Replacing focused slot (s9, color 1) with s10 inherits color 1 and frees s9
        layout.select_session("s10");
        assert_eq!(layout.session_color("s9"), None);
        assert_eq!(layout.session_color("s10"), Some(1));
    }

    #[test]
    fn closing_back_to_single_view_clears_all_colors() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        layout.split_with_session("s2", SplitOrientation::Vertical);
        assert_eq!(layout.visible_session_colors().len(), 2);

        let remaining = layout.close_focused_slot();
        assert_eq!(remaining.as_deref(), Some("s1"));
        assert!(!layout.is_split());
        assert_eq!(layout.visible_session_ids(), vec!["s1"]);
        assert!(layout.visible_session_colors().is_empty());
        assert_eq!(layout.session_color("s1"), None);

        // Re-entering split starts cleanly from colors 0 and 1
        layout.split_with_session("s3", SplitOrientation::Horizontal);
        assert_eq!(layout.session_color("s1"), Some(0));
        assert_eq!(layout.session_color("s3"), Some(1));
    }

    #[test]
    fn compute_drop_zone_classifies_center_edges_and_corners() {
        assert_eq!(compute_drop_zone(50.0, 50.0, 100.0, 100.0), DropZone::Center);
        assert_eq!(compute_drop_zone(25.0, 75.0, 100.0, 100.0), DropZone::Center);
        assert_eq!(compute_drop_zone(10.0, 50.0, 100.0, 100.0), DropZone::Left);
        assert_eq!(compute_drop_zone(90.0, 50.0, 100.0, 100.0), DropZone::Right);
        assert_eq!(compute_drop_zone(50.0, 10.0, 100.0, 100.0), DropZone::Top);
        assert_eq!(compute_drop_zone(50.0, 90.0, 100.0, 100.0), DropZone::Bottom);

        // Corners split cleanly along diagonals (nearest edge wins)
        assert_eq!(compute_drop_zone(12.0, 4.0, 100.0, 100.0), DropZone::Top);
        assert_eq!(compute_drop_zone(4.0, 12.0, 100.0, 100.0), DropZone::Left);
        assert_eq!(compute_drop_zone(96.0, 88.0, 100.0, 100.0), DropZone::Right);
        assert_eq!(compute_drop_zone(88.0, 96.0, 100.0, 100.0), DropZone::Bottom);
    }

    #[test]
    fn drop_from_sidebar_onto_single_session_splits_in_all_directions() {
        for (zone, expected_order, expected_orient) in [
            (DropZone::Left, vec!["s2", "s1"], SplitOrientation::Horizontal),
            (DropZone::Right, vec!["s1", "s2"], SplitOrientation::Horizontal),
            (DropZone::Top, vec!["s2", "s1"], SplitOrientation::Vertical),
            (DropZone::Bottom, vec!["s1", "s2"], SplitOrientation::Vertical),
        ] {
            let mut layout = SessionSplitLayout::new();
            layout.select_session("s1");
            let root_slot = layout.root_slot_id().unwrap().to_string();

            assert_eq!(
                layout.drop_session_on_slot("s2", &root_slot, zone),
                DropOutcome::Rebuilt
            );
            assert!(layout.is_split());
            assert_eq!(layout.visible_session_ids(), expected_order);
            assert_eq!(layout.focused_session_id(), Some("s2"));
            assert!(matches!(
                layout.root(),
                Some(ViewportNode::Split { orientation, .. }) if *orientation == expected_orient
            ));
            assert_eq!(layout.visible_session_colors().len(), 2);
            assert_ne!(layout.session_color("s1"), layout.session_color("s2"));
        }
    }

    #[test]
    fn drop_hidden_session_on_center_replaces_target_and_inherits_color() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        layout.split_with_session("s2", SplitOrientation::Horizontal);

        let s1_slot = layout.find_slot_for_session("s1").unwrap().to_string();
        let s1_color = layout.session_color("s1").unwrap();
        let s2_color = layout.session_color("s2").unwrap();

        assert_eq!(
            layout.drop_session_on_slot("s3", &s1_slot, DropZone::Center),
            DropOutcome::Rebuilt
        );
        assert_eq!(layout.visible_session_ids(), vec!["s3", "s2"]);
        assert_eq!(layout.focused_session_id(), Some("s3"));
        assert_eq!(layout.session_color("s1"), None);
        assert_eq!(layout.session_color("s3"), Some(s1_color));
        assert_eq!(layout.session_color("s2"), Some(s2_color));
    }

    #[test]
    fn drop_visible_panel_on_center_swaps_slots_and_preserves_colors() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        layout.split_with_session("s2", SplitOrientation::Horizontal);

        let c1 = layout.session_color("s1").unwrap();
        let c2 = layout.session_color("s2").unwrap();
        let s2_slot = layout.find_slot_for_session("s2").unwrap().to_string();

        // Drag s1 onto center of s2 -> swaps positions while keeping each panel's color
        assert_eq!(
            layout.drop_session_on_slot("s1", &s2_slot, DropZone::Center),
            DropOutcome::Rebuilt
        );
        assert_eq!(layout.visible_session_ids(), vec!["s2", "s1"]);
        assert_eq!(layout.focused_session_id(), Some("s1"));
        assert_eq!(layout.session_color("s1"), Some(c1));
        assert_eq!(layout.session_color("s2"), Some(c2));
    }

    #[test]
    fn drop_visible_panel_on_edge_moves_and_restructures_tree_preserving_colors() {
        // Two-slot case: [s1 | s2] -> drag s1 to Bottom of s2 -> [s2 / s1]
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        layout.split_with_session("s2", SplitOrientation::Horizontal);
        let c1 = layout.session_color("s1").unwrap();
        let c2 = layout.session_color("s2").unwrap();
        let s2_slot = layout.find_slot_for_session("s2").unwrap().to_string();

        assert_eq!(
            layout.drop_session_on_slot("s1", &s2_slot, DropZone::Bottom),
            DropOutcome::Rebuilt
        );
        assert_eq!(layout.visible_session_ids(), vec!["s2", "s1"]);
        assert_eq!(layout.focused_session_id(), Some("s1"));
        assert_eq!(layout.session_color("s1"), Some(c1));
        assert_eq!(layout.session_color("s2"), Some(c2));
        assert!(matches!(
            layout.root(),
            Some(ViewportNode::Split { orientation: SplitOrientation::Vertical, .. })
        ));

        // Three-slot case: add s3 to the right of s1, then move s3 to Left of s2
        layout.split_with_session("s3", SplitOrientation::Horizontal);
        let c3 = layout.session_color("s3").unwrap();
        let s2_slot = layout.find_slot_for_session("s2").unwrap().to_string();
        assert_eq!(
            layout.drop_session_on_slot("s3", &s2_slot, DropZone::Left),
            DropOutcome::Rebuilt
        );
        assert_eq!(layout.visible_session_ids(), vec!["s3", "s2", "s1"]);
        assert_eq!(layout.session_color("s1"), Some(c1));
        assert_eq!(layout.session_color("s2"), Some(c2));
        assert_eq!(layout.session_color("s3"), Some(c3));
    }

    #[test]
    fn self_drop_is_noop() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        let s1_slot = layout.root_slot_id().unwrap().to_string();
        assert!(!layout.can_drop_session_on_slot("s1", &s1_slot, DropZone::Right));
        assert_eq!(
            layout.drop_session_on_slot("s1", &s1_slot, DropZone::Right),
            DropOutcome::NoOp
        );
        assert!(!layout.is_split());
    }

    #[test]
    fn toggle_split_orientation_flips_immediate_parent() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        assert!(!layout.toggle_focused_split_orientation());

        layout.split_with_session("s2", SplitOrientation::Horizontal);
        assert!(layout.toggle_focused_split_orientation());
        assert!(matches!(
            layout.root(),
            Some(ViewportNode::Split { orientation: SplitOrientation::Vertical, .. })
        ));
        assert!(layout.toggle_focused_split_orientation());
        assert!(matches!(
            layout.root(),
            Some(ViewportNode::Split { orientation: SplitOrientation::Horizontal, .. })
        ));
    }

    #[test]
    fn layout_presets_preserve_slots_and_colors() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        layout.split_with_session("s2", SplitOrientation::Horizontal);
        layout.split_with_session("s3", SplitOrientation::Horizontal);
        layout.split_with_session("s4", SplitOrientation::Horizontal);
        let colors_before = layout.visible_session_colors();

        // 2x2 Grid
        assert!(layout.apply_layout_preset(LayoutPreset::Grid));
        assert_eq!(layout.visible_session_ids(), vec!["s1", "s2", "s3", "s4"]);
        assert_eq!(layout.visible_session_colors(), colors_before);
        assert!(matches!(
            layout.root(),
            Some(ViewportNode::Split {
                orientation: SplitOrientation::Vertical,
                first,
                second,
                ..
            }) if matches!(**first, ViewportNode::Split { orientation: SplitOrientation::Horizontal, .. })
                && matches!(**second, ViewportNode::Split { orientation: SplitOrientation::Horizontal, .. })
        ));

        // Main + Stack
        assert!(layout.apply_layout_preset(LayoutPreset::MainAndStack));
        assert_eq!(layout.visible_session_colors(), colors_before);
        assert!(matches!(
            layout.root(),
            Some(ViewportNode::Split {
                orientation: SplitOrientation::Horizontal,
                first,
                second,
                ..
            }) if matches!(**first, ViewportNode::Slot { ref session_id, .. } if session_id == "s1")
                && matches!(**second, ViewportNode::Split { orientation: SplitOrientation::Vertical, .. })
        ));

        // Cycling presets
        assert!(layout.cycle_layout_preset().is_some());
    }

    #[test]
    fn save_and_restore_preserves_nested_layout_ratios_colors_and_focus() {
        // Build: Left column = [X (top) / Z (bottom)], Right column = [Y]
        let mut original = SessionSplitLayout::new();
        original.select_session("x");
        original.split_with_session("y", SplitOrientation::Horizontal);
        original.focus_session("x");
        original.split_with_session("z", SplitOrientation::Vertical);
        // Focused slot is now "z"
        assert_eq!(original.focused_session_id(), Some("z"));

        let cx = original.session_color("x").unwrap();
        let cy = original.session_color("y").unwrap();
        let cz = original.session_color("z").unwrap();

        let indices = HashMap::from([("x", 0usize), ("y", 1), ("z", 2)]);
        let live_ratios = HashMap::from([
            (vec![], 400u16),       // outer horizontal split: 40% left / 60% right
            (vec![false], 650u16),  // inner vertical split on left: 65% X / 35% Z
        ]);

        let saved = original
            .to_saved(&indices, &live_ratios)
            .expect("split layout should serialize");
        assert_eq!(saved.focused_session_index, Some(2));

        // Restore into a brand-new SessionSplitLayout with fresh runtime UUIDs
        let mut restored = SessionSplitLayout::new();
        let new_ids = vec!["new-x".to_string(), "new-y".to_string(), "new-z".to_string()];
        assert!(restored.restore_from_saved(&saved, &new_ids));

        assert!(restored.is_split());
        assert_eq!(restored.visible_session_ids(), vec!["new-x", "new-z", "new-y"]);
        assert_eq!(restored.focused_session_id(), Some("new-z"));
        assert_eq!(restored.session_color("new-x"), Some(cx));
        assert_eq!(restored.session_color("new-y"), Some(cy));
        assert_eq!(restored.session_color("new-z"), Some(cz));

        assert!(matches!(
            restored.root(),
            Some(ViewportNode::Split {
                orientation: SplitOrientation::Horizontal,
                ratio_milli: Some(400),
                first,
                second,
            }) if matches!(
                **first,
                ViewportNode::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio_milli: Some(650),
                    ..
                }
            ) && matches!(**second, ViewportNode::Slot { ref session_id, .. } if session_id == "new-y")
        ));
    }

    #[test]
    fn restore_prunes_out_of_bounds_and_duplicate_indices_safely() {
        let saved = SavedViewportLayout {
            root: SavedViewportNode::Split {
                orientation: "horizontal".to_string(),
                ratio: Some(0.5),
                first: Box::new(SavedViewportNode::Split {
                    orientation: "vertical".to_string(),
                    ratio: Some(0.5),
                    first: Box::new(SavedViewportNode::Slot { session_index: 0, color_index: Some(0) }),
                    // Out-of-bounds index should be pruned, promoting index 0
                    second: Box::new(SavedViewportNode::Slot { session_index: 99, color_index: Some(1) }),
                }),
                second: Box::new(SavedViewportNode::Slot { session_index: 1, color_index: Some(0) }),
            },
            focused_session_index: Some(99),
        };

        let mut layout = SessionSplitLayout::new();
        let ids = vec!["s0".to_string(), "s1".to_string()];
        assert!(layout.restore_from_saved(&saved, &ids));
        assert_eq!(layout.visible_session_ids(), vec!["s0", "s1"]);
        // Invalid focused index falls back to first slot
        assert_eq!(layout.focused_session_id(), Some("s0"));
        // Duplicate color_index 0 on s1 gets reassigned a collision-free color
        assert_ne!(layout.session_color("s0"), layout.session_color("s1"));
    }

    #[test]
    fn single_session_layout_is_not_persisted() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        let indices = HashMap::from([("s1", 0usize)]);
        assert_eq!(layout.to_saved(&indices, &HashMap::new()), None);
    }

    #[test]
    fn remove_destroyed_session_promotes_sibling_or_fallback() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("s1");
        layout.split_with_session("s2", SplitOrientation::Horizontal);

        // Destroying hidden s3 does not disturb split
        assert_eq!(layout.remove_session("s3", None).as_deref(), Some("s2"));
        assert_eq!(layout.visible_session_ids(), vec!["s1", "s2"]);

        // Destroying visible s2 promotes s1 and clears split colors
        assert_eq!(layout.remove_session("s2", None).as_deref(), Some("s1"));
        assert!(!layout.is_split());
        assert_eq!(layout.visible_session_ids(), vec!["s1"]);
        assert!(layout.visible_session_colors().is_empty());

        // Destroying sole visible s1 falls back to s4
        assert_eq!(layout.remove_session("s1", Some("s4")).as_deref(), Some("s4"));
        assert_eq!(layout.visible_session_ids(), vec!["s4"]);

        // Destroying last session clears layout
        assert_eq!(layout.remove_session("s4", None), None);
        assert!(layout.visible_session_ids().is_empty());
    }

    #[test]
    fn directional_navigation_across_split_sessions() {
        let mut layout = SessionSplitLayout::new();
        layout.select_session("left");
        layout.split_with_session("top_right", SplitOrientation::Horizontal);
        layout.split_with_session("bottom_right", SplitOrientation::Vertical);

        // Focused on bottom_right
        assert_eq!(layout.focused_session_id(), Some("bottom_right"));

        assert_eq!(layout.navigate(Direction::Up).as_deref(), Some("top_right"));
        assert_eq!(layout.navigate(Direction::Left).as_deref(), Some("left"));
        assert_eq!(layout.navigate(Direction::Left), None);
        assert_eq!(layout.navigate(Direction::Right).as_deref(), Some("top_right"));
        assert_eq!(layout.navigate(Direction::Down).as_deref(), Some("bottom_right"));
    }
}
