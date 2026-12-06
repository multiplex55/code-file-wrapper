//! Cached native-key hierarchy and visible-row projection for the project tree.
use crate::{
    catalog::{Entry, EntryKind, EntryState},
    context::RelativeKey,
};
#[cfg(test)]
use std::ops::Range;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(crate) const ROW_HEIGHT: f32 = 25.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VisibleRow {
    pub key: RelativeKey,
    pub depth: usize,
    pub directory: bool,
    pub expanded: bool,
    pub has_children: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SelectionCounts {
    pub eligible_files: usize,
    pub selected_files: usize,
    pub known_bytes: u64,
    pub selected_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TriState {
    None,
    Partial,
    All,
}

impl SelectionCounts {
    pub fn tri_state(self) -> TriState {
        if self.selected_files == 0 {
            TriState::None
        } else if self.selected_files == self.eligible_files {
            TriState::All
        } else {
            TriState::Partial
        }
    }

    fn add(&mut self, other: Self) {
        self.eligible_files = self.eligible_files.saturating_add(other.eligible_files);
        self.selected_files = self.selected_files.saturating_add(other.selected_files);
        self.known_bytes = self.known_bytes.saturating_add(other.known_bytes);
        self.selected_bytes = self.selected_bytes.saturating_add(other.selected_bytes);
    }

    fn subtract(&mut self, other: Self) {
        self.eligible_files = self.eligible_files.saturating_sub(other.eligible_files);
        self.selected_files = self.selected_files.saturating_sub(other.selected_files);
        self.known_bytes = self.known_bytes.saturating_sub(other.known_bytes);
        self.selected_bytes = self.selected_bytes.saturating_sub(other.selected_bytes);
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RenderStats {
    pub projection_rebuilds: u64,
    pub topology_nodes: usize,
    pub projected_rows: usize,
    pub rendered_rows: usize,
    pub rendered_start: usize,
    pub rendered_end: usize,
}

#[derive(Default)]
struct Node {
    entry: Option<Entry>,
    parent: Option<RelativeKey>,
    children: BTreeSet<RelativeKey>,
    own_counts: SelectionCounts,
    counts: SelectionCounts,
}

impl Node {
    fn is_directory(&self) -> bool {
        self.entry
            .as_ref()
            .is_none_or(|entry| entry.kind == EntryKind::Directory)
    }
}

/// Selection is supplied by the controller; only topology, expansion and the
/// cached projection live here. Filtering and viewporting never mutate choices.
#[derive(Default)]
pub(crate) struct FileTree {
    nodes: BTreeMap<RelativeKey, Node>,
    roots: BTreeSet<RelativeKey>,
    expanded: BTreeSet<RelativeKey>,
    filter_collapsed: BTreeSet<RelativeKey>,
    pub filter_text: String,
    filter_query: String,
    focused: Option<RelativeKey>,
    scroll_target: Option<RelativeKey>,
    projection: Vec<VisibleRow>,
    projection_index: BTreeMap<RelativeKey, usize>,
    projection_dirty: bool,
    project_epoch: Option<u64>,
    catalog_epoch: Option<u64>,
    synced_len: usize,
    selection_revision: Option<u64>,
    selected_snapshot: BTreeSet<RelativeKey>,
    complete: bool,
    totals: SelectionCounts,
    #[cfg(test)]
    render_stats: RenderStats,
}

impl FileTree {
    /// Merge newly delivered catalog rows by their native relative keys.
    /// Existing expansion/filter/focus survives same-project refreshes.
    pub fn sync(
        &mut self,
        project_epoch: u64,
        catalog_epoch: u64,
        rows: &[Entry],
        selected: &BTreeSet<RelativeKey>,
        selection_revision: u64,
        complete: bool,
    ) {
        let new_project = self.project_epoch != Some(project_epoch);
        if new_project {
            self.nodes.clear();
            self.roots.clear();
            self.expanded.clear();
            self.filter_collapsed.clear();
            self.filter_text.clear();
            self.filter_query.clear();
            self.focused = None;
            self.scroll_target = None;
            self.synced_len = 0;
            self.catalog_epoch = None;
            self.selection_revision = None;
            self.selected_snapshot.clear();
            self.totals = SelectionCounts::default();
            self.project_epoch = Some(project_epoch);
            self.projection_dirty = true;
        }

        let new_catalog = self.catalog_epoch != Some(catalog_epoch) || rows.len() < self.synced_len;
        if new_catalog {
            self.nodes.clear();
            self.roots.clear();
            self.synced_len = 0;
            self.catalog_epoch = Some(catalog_epoch);
            self.selection_revision = None;
            self.selected_snapshot.clear();
            self.totals = SelectionCounts::default();
            self.projection_dirty = true;
        }

        let mut catalog_changed = new_catalog;
        if rows.len() > self.synced_len {
            for entry in &rows[self.synced_len..] {
                self.upsert(entry.clone(), selected);
            }
            self.synced_len = rows.len();
            catalog_changed = true;
            self.projection_dirty = true;
        }

        let completion_changed = self.complete != complete;
        self.complete = complete;
        if self.selection_revision != Some(selection_revision) {
            self.apply_selection_changes(selected);
            self.selection_revision = Some(selection_revision);
        }

        if complete && (completion_changed || catalog_changed) {
            self.expanded
                .retain(|key| self.nodes.get(key).is_some_and(Node::is_directory));
            if self
                .focused
                .as_ref()
                .is_some_and(|key| !self.nodes.contains_key(key))
            {
                self.focused = None;
            }
            if self
                .scroll_target
                .as_ref()
                .is_some_and(|key| !self.nodes.contains_key(key))
            {
                self.scroll_target = None;
            }
        }
    }

    pub fn set_filter(&mut self, text: String) {
        if self.filter_text != text {
            self.filter_text = text;
        }
        let query = self.filter_text.trim().to_lowercase();
        if self.filter_query != query {
            self.filter_query = query;
            self.filter_collapsed.clear();
            self.projection_dirty = true;
        }
    }

    pub fn prepare_projection(&mut self) {
        self.rebuild_projection_if_needed();
    }

    pub fn visible_rows(&self) -> &[VisibleRow] {
        &self.projection
    }

    pub fn projected_index(&self, key: &RelativeKey) -> Option<usize> {
        self.projection_index.get(key).copied()
    }

    pub fn focused(&self) -> Option<&RelativeKey> {
        self.focused.as_ref()
    }

    pub fn set_focused(&mut self, key: Option<RelativeKey>) {
        if key
            .as_ref()
            .is_some_and(|key| !self.nodes.contains_key(key))
        {
            return;
        }
        self.focused = key;
    }

    pub fn request_scroll_to(&mut self, key: RelativeKey) {
        if self.nodes.contains_key(&key) {
            self.scroll_target = Some(key);
        }
    }

    pub fn scroll_target(&self) -> Option<&RelativeKey> {
        self.scroll_target.as_ref()
    }

    pub fn clear_scroll_target(&mut self) {
        self.scroll_target = None;
    }

    pub fn toggle_expanded(&mut self, key: &RelativeKey) {
        if !self.nodes.get(key).is_some_and(Node::is_directory) {
            return;
        }
        if self.filter_query.is_empty() {
            if !self.expanded.remove(key) {
                self.expanded.insert(key.clone());
            }
        } else if !self.filter_collapsed.remove(key) {
            self.filter_collapsed.insert(key.clone());
        }
        self.projection_dirty = true;
    }

    #[cfg(test)]
    pub fn is_expanded(&self, key: &RelativeKey) -> bool {
        if self.filter_query.is_empty() {
            self.expanded.contains(key)
        } else {
            !self.filter_collapsed.contains(key)
        }
    }

    pub fn entry(&self, key: &RelativeKey) -> Option<&Entry> {
        self.nodes.get(key).and_then(|node| node.entry.as_ref())
    }

    pub fn counts_for(&self, key: &RelativeKey) -> SelectionCounts {
        self.nodes
            .get(key)
            .map_or_else(SelectionCounts::default, |node| node.counts)
    }

    pub fn totals(&self) -> SelectionCounts {
        self.totals
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    #[cfg(test)]
    pub fn render_stats(&self) -> RenderStats {
        self.render_stats
    }

    #[cfg(test)]
    pub fn record_rendered_range(&mut self, range: Range<usize>) {
        let start = range.start.min(self.projection.len());
        let end = range.end.min(self.projection.len()).max(start);
        self.render_stats.projected_rows = self.projection.len();
        self.render_stats.rendered_start = start;
        self.render_stats.rendered_end = end;
        self.render_stats.rendered_rows = end - start;
    }

    fn upsert(&mut self, entry: Entry, selected: &BTreeSet<RelativeKey>) {
        let key = entry.key.clone();
        self.ensure_node(key.clone());
        let old_counts = self
            .nodes
            .get(&key)
            .map_or_else(SelectionCounts::default, |node| node.own_counts);
        let new_counts = own_counts(&entry, selected.contains(&key));
        if let Some(node) = self.nodes.get_mut(&key) {
            node.entry = Some(entry);
            node.own_counts = new_counts;
        }
        self.adjust_counts(&key, old_counts, new_counts);
        if selected.contains(&key) {
            self.selected_snapshot.insert(key);
        } else {
            self.selected_snapshot.remove(&key);
        }
        self.projection_dirty = true;
    }

    fn ensure_node(&mut self, key: RelativeKey) {
        if self.nodes.contains_key(&key) {
            return;
        }
        let parent = parent_key(&key);
        if let Some(parent) = &parent {
            self.ensure_node(parent.clone());
        }
        self.nodes.insert(
            key.clone(),
            Node {
                entry: None,
                parent: parent.clone(),
                children: BTreeSet::new(),
                own_counts: SelectionCounts::default(),
                counts: SelectionCounts::default(),
            },
        );
        if let Some(parent) = parent {
            if let Some(node) = self.nodes.get_mut(&parent) {
                node.children.insert(key);
            }
        } else {
            self.roots.insert(key);
        }
    }

    fn apply_selection_changes(&mut self, selected: &BTreeSet<RelativeKey>) {
        let changed: Vec<_> = self
            .selected_snapshot
            .symmetric_difference(selected)
            .cloned()
            .collect();
        for key in changed {
            let old_selected = self.selected_snapshot.contains(&key);
            let new_selected = selected.contains(&key);
            if let Some(entry) = self.entry(&key) {
                let old_counts = own_counts(entry, old_selected);
                let new_counts = own_counts(entry, new_selected);
                if let Some(node) = self.nodes.get_mut(&key) {
                    node.own_counts = new_counts;
                }
                self.adjust_counts(&key, old_counts, new_counts);
            }
            if new_selected {
                self.selected_snapshot.insert(key);
            } else {
                self.selected_snapshot.remove(&key);
            }
        }
    }

    fn adjust_counts(&mut self, key: &RelativeKey, old: SelectionCounts, new: SelectionCounts) {
        if old == new {
            return;
        }
        let mut current = Some(key.clone());
        while let Some(key) = current {
            let Some(node) = self.nodes.get_mut(&key) else {
                break;
            };
            node.counts.subtract(old);
            node.counts.add(new);
            current = node.parent.clone();
        }
        self.totals.subtract(old);
        self.totals.add(new);
    }

    fn rebuild_projection_if_needed(&mut self) {
        if !self.projection_dirty {
            return;
        }
        self.projection.clear();

        if self.filter_query.is_empty() {
            let roots: Vec<_> = self.roots.iter().cloned().collect();
            for root in roots {
                self.append_unfiltered(&root, 0);
            }
        } else {
            let query = self.filter_query.clone();
            let mut matching = BTreeSet::new();
            for key in self.nodes.keys() {
                if node_matches(key.as_path(), &query) {
                    matching.insert(key.clone());
                }
            }
            let mut included = BTreeSet::new();
            for key in &matching {
                let mut cursor = Some(key.clone());
                while let Some(current) = cursor {
                    if !included.insert(current.clone()) {
                        break;
                    }
                    cursor = self
                        .nodes
                        .get(&current)
                        .and_then(|node| node.parent.clone());
                }
            }
            let roots: Vec<_> = self.roots.iter().cloned().collect();
            for root in roots {
                self.append_filtered(&root, 0, &included);
            }
        }

        self.projection_dirty = false;
        self.projection_index = self
            .projection
            .iter()
            .enumerate()
            .map(|(index, row)| (row.key.clone(), index))
            .collect();
        #[cfg(test)]
        {
            self.render_stats.projection_rebuilds =
                self.render_stats.projection_rebuilds.saturating_add(1);
            self.render_stats.topology_nodes = self.nodes.len();
            self.render_stats.projected_rows = self.projection.len();
        }
    }

    fn append_unfiltered(&mut self, key: &RelativeKey, depth: usize) {
        let Some(node) = self.nodes.get(key) else {
            return;
        };
        let directory = node.is_directory();
        let has_children = !node.children.is_empty();
        let expanded = directory && self.expanded.contains(key) && has_children;
        let children: Vec<_> = if expanded {
            node.children.iter().cloned().collect()
        } else {
            Vec::new()
        };
        self.projection.push(VisibleRow {
            key: key.clone(),
            depth,
            directory,
            expanded,
            has_children,
        });
        if expanded {
            for child in children {
                self.append_unfiltered(&child, depth + 1);
            }
        }
    }

    fn append_filtered(
        &mut self,
        key: &RelativeKey,
        depth: usize,
        included: &BTreeSet<RelativeKey>,
    ) {
        if !included.contains(key) {
            return;
        }
        let Some(node) = self.nodes.get(key) else {
            return;
        };
        let directory = node.is_directory();
        let has_children = node.children.iter().any(|child| included.contains(child));
        let expanded = directory && !self.filter_collapsed.contains(key) && has_children;
        let children: Vec<_> = if expanded {
            node.children
                .iter()
                .filter(|child| included.contains(*child))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        self.projection.push(VisibleRow {
            key: key.clone(),
            depth,
            directory,
            expanded,
            has_children,
        });
        if expanded {
            for child in children {
                self.append_filtered(&child, depth + 1, included);
            }
        }
    }
}

fn parent_key(key: &RelativeKey) -> Option<RelativeKey> {
    let parent = key.as_path().parent()?;
    (!parent.as_os_str().is_empty())
        .then(|| RelativeKey::new(parent).ok())
        .flatten()
}

fn own_counts(entry: &Entry, selected: bool) -> SelectionCounts {
    let mut counts = SelectionCounts::default();
    if entry.kind == EntryKind::File {
        counts.known_bytes = entry.bytes.unwrap_or_default();
        if entry.state == EntryState::Admitted {
            counts.eligible_files = 1;
            if selected {
                counts.selected_files = 1;
                counts.selected_bytes = entry.bytes.unwrap_or_default();
            }
        }
    }
    counts
}

fn node_matches(path: &Path, query: &str) -> bool {
    let full = path.to_string_lossy().to_lowercase();
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .to_lowercase();
    name.contains(query) || full.contains(query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog_policy::Reason, detection::RowDetection};
    use std::time::SystemTime;

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    fn visible(tree: &mut FileTree) -> Vec<VisibleRow> {
        tree.prepare_projection();
        tree.visible_rows().to_vec()
    }

    fn entry(path: &str, kind: EntryKind, state: EntryState, bytes: Option<u64>) -> Entry {
        Entry {
            key: key(path),
            kind,
            state,
            reason: Reason::Ordinary,
            bytes,
            modified: Option::<SystemTime>::None,
            identity: None,
            detection: RowDetection::default(),
        }
    }

    fn sample_entries() -> Vec<Entry> {
        vec![
            entry("src", EntryKind::Directory, EntryState::Admitted, None),
            entry("src/a.rs", EntryKind::File, EntryState::Admitted, Some(11)),
            entry("src/deep", EntryKind::Directory, EntryState::Admitted, None),
            entry(
                "src/deep/b.rs",
                EntryKind::File,
                EntryState::Admitted,
                Some(17),
            ),
            entry(
                "src/deep/hidden-support",
                EntryKind::File,
                EntryState::Admitted,
                Some(5),
            ),
            entry(
                "src/private.pem",
                EntryKind::File,
                EntryState::Excluded,
                Some(3),
            ),
        ]
    }

    #[test]
    fn counts_cover_collapsed_filtered_and_offscreen_descendants() {
        let rows = sample_entries();
        let selected = [key("src/a.rs"), key("src/deep/hidden-support")]
            .into_iter()
            .collect();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &selected, 1, false);

        let counts = tree.counts_for(&key("src"));
        assert_eq!(counts.eligible_files, 3);
        assert_eq!(counts.selected_files, 2);
        assert_eq!(counts.known_bytes, 36);
        assert_eq!(counts.selected_bytes, 16);
        assert_eq!(counts.tri_state(), TriState::Partial);

        assert_eq!(
            visible(&mut tree)
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            [key("src")]
        );
        tree.set_filter("hidden-support".into());
        assert_eq!(
            visible(&mut tree)
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            [key("src"), key("src/deep"), key("src/deep/hidden-support")]
        );
        assert_eq!(tree.counts_for(&key("src")), counts);

        tree.toggle_expanded(&key("src"));
        assert_eq!(
            visible(&mut tree)
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            [key("src")]
        );
        tree.set_filter(String::new());
        assert_eq!(
            visible(&mut tree)
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            [key("src")]
        );
        assert_eq!(tree.counts_for(&key("src")), counts);
    }

    #[test]
    fn projection_is_cached_until_filter_expansion_or_catalog_changes() {
        let rows = sample_entries();
        let selected = BTreeSet::new();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &selected, 1, false);
        visible(&mut tree);
        assert_eq!(tree.render_stats().projection_rebuilds, 1);
        assert_eq!(tree.projected_index(&key("src")), Some(0));
        assert_eq!(tree.projected_index(&key("src/a.rs")), None);

        for _ in 0..10 {
            visible(&mut tree);
        }
        assert_eq!(tree.render_stats().projection_rebuilds, 1);

        tree.sync(1, 1, &rows, &selected, 2, false);
        visible(&mut tree);
        assert_eq!(tree.render_stats().projection_rebuilds, 1);

        tree.set_filter("b.rs".into());
        visible(&mut tree);
        assert_eq!(tree.render_stats().projection_rebuilds, 2);
        assert_eq!(tree.projected_index(&key("src/deep/b.rs")), Some(2));
        assert_eq!(tree.projected_index(&key("src/a.rs")), None);
        tree.set_filter("b.rs".into());
        visible(&mut tree);
        assert_eq!(tree.render_stats().projection_rebuilds, 2);

        tree.toggle_expanded(&key("src"));
        visible(&mut tree);
        assert_eq!(tree.render_stats().projection_rebuilds, 3);
        assert_eq!(tree.projected_index(&key("src/deep/b.rs")), None);

        tree.sync(1, 2, &rows, &selected, 2, false);
        visible(&mut tree);
        assert_eq!(tree.render_stats().projection_rebuilds, 4);
    }

    #[test]
    fn incremental_selection_and_catalog_deltas_keep_ancestor_counts_exact() {
        let mut rows = sample_entries();
        let mut selected = BTreeSet::new();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &selected, 1, false);

        selected.insert(key("src/a.rs"));
        tree.sync(1, 1, &rows, &selected, 2, false);
        assert_eq!(tree.counts_for(&key("src")).selected_files, 1);
        assert_eq!(tree.counts_for(&key("src")).selected_bytes, 11);

        selected.insert(key("src/deep/hidden-support"));
        tree.sync(1, 1, &rows, &selected, 3, false);
        assert_eq!(tree.counts_for(&key("src")).selected_files, 2);
        assert_eq!(tree.counts_for(&key("src")).selected_bytes, 16);

        selected.remove(&key("src/a.rs"));
        tree.sync(1, 1, &rows, &selected, 4, false);
        assert_eq!(tree.counts_for(&key("src")).selected_files, 1);
        assert_eq!(tree.counts_for(&key("src")).selected_bytes, 5);

        rows.push(entry(
            "src/new.rs",
            EntryKind::File,
            EntryState::Admitted,
            Some(13),
        ));
        selected.insert(key("src/new.rs"));
        tree.sync(1, 1, &rows, &selected, 4, false);
        let counts = tree.counts_for(&key("src"));
        assert_eq!(counts.eligible_files, 4);
        assert_eq!(counts.selected_files, 2);
        assert_eq!(counts.known_bytes, 49);
        assert_eq!(counts.selected_bytes, 18);
    }

    #[test]
    fn refresh_preserves_valid_expansion_focus_and_removes_deleted_rows() {
        let rows = sample_entries();
        let selected = BTreeSet::new();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &selected, 1, true);
        tree.toggle_expanded(&key("src"));
        tree.set_focused(Some(key("src/a.rs")));
        visible(&mut tree);

        let refreshed: Vec<_> = rows
            .into_iter()
            .filter(|entry| entry.key != key("src/a.rs"))
            .collect();
        tree.sync(1, 2, &refreshed, &selected, 2, true);
        assert!(tree.is_expanded(&key("src")));
        assert!(tree.entry(&key("src/a.rs")).is_none());
        assert_ne!(tree.focused(), Some(&key("src/a.rs")));
        assert!(visible(&mut tree)
            .iter()
            .any(|row| row.key == key("src/deep")));
    }

    #[test]
    fn same_key_focus_survives_refresh_when_its_row_is_still_present() {
        let rows = sample_entries();
        let selected = BTreeSet::new();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &selected, 1, true);
        tree.toggle_expanded(&key("src"));
        tree.toggle_expanded(&key("src/deep"));
        tree.set_focused(Some(key("src/deep/b.rs")));
        visible(&mut tree);

        let refreshed: Vec<_> = rows
            .into_iter()
            .filter(|entry| entry.key != key("src/a.rs"))
            .collect();
        tree.sync(1, 2, &refreshed, &selected, 2, true);

        assert_eq!(tree.focused(), Some(&key("src/deep/b.rs")));
        assert!(visible(&mut tree)
            .iter()
            .any(|row| row.key == key("src/deep/b.rs")));
    }

    #[test]
    fn filtered_projection_keeps_native_keys_and_sorts_siblings_stably() {
        let rows = vec![
            entry("src/z.rs", EntryKind::File, EntryState::Admitted, Some(1)),
            entry("src", EntryKind::Directory, EntryState::Admitted, None),
            entry("src/a.rs", EntryKind::File, EntryState::Admitted, Some(1)),
        ];
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &BTreeSet::new(), 1, true);
        tree.toggle_expanded(&key("src"));
        assert_eq!(
            visible(&mut tree)
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            [key("src"), key("src/a.rs"), key("src/z.rs")]
        );
    }

    #[test]
    fn egui_visible_range_stats_remain_bounded_for_large_projections() {
        let entries: Vec<_> = (0..10_000)
            .map(|index| {
                entry(
                    &format!("file-{index:05}.rs"),
                    EntryKind::File,
                    EntryState::Admitted,
                    Some(1),
                )
            })
            .collect();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &entries, &BTreeSet::new(), 1, true);
        let total_rows = visible(&mut tree).len();
        let mut rendered = 0..0;
        let _ = egui::Context::default().run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 420.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().show_rows(
                        ui,
                        ROW_HEIGHT,
                        total_rows,
                        |_ui, range| rendered = range,
                    );
                });
            },
        );
        tree.record_rendered_range(rendered.clone());
        let stats = tree.render_stats();
        assert_eq!(stats.projected_rows, 10_000);
        assert_eq!(stats.rendered_rows, rendered.len());
        assert!(stats.rendered_rows < stats.projected_rows);
        assert!(
            stats.rendered_rows < 64,
            "rendered {} rows",
            stats.rendered_rows
        );
        assert_eq!(
            stats.rendered_end - stats.rendered_start,
            stats.rendered_rows
        );
    }

    #[test]
    fn project_switch_discards_filter_expansion_and_focus() {
        let rows = sample_entries();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &BTreeSet::new(), 1, true);
        tree.set_filter("hidden".into());
        tree.toggle_expanded(&key("src"));
        tree.set_focused(Some(key("src/a.rs")));
        tree.sync(2, 2, &rows, &BTreeSet::new(), 2, false);

        assert!(tree.filter_text.is_empty());
        assert!(!tree.is_expanded(&key("src")));
        assert_eq!(tree.focused(), None);
    }

    #[test]
    fn root_level_native_keys_need_no_synthetic_parent() {
        let rows = vec![entry(
            "extensionless",
            EntryKind::File,
            EntryState::Admitted,
            Some(9),
        )];
        let selected = [key("extensionless")].into_iter().collect();
        let mut tree = FileTree::default();
        tree.sync(1, 1, &rows, &selected, 1, true);
        assert_eq!(tree.totals().eligible_files, 1);
        assert_eq!(tree.totals().selected_files, 1);
        assert_eq!(
            visible(&mut tree)[0].key.as_path(),
            Path::new("extensionless")
        );
    }
}
