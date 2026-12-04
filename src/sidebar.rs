use std::fs;
use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::is_key_press;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusTarget {
    Terminal,
    Sidebar,
    SidebarMenu,
    Prompt(PromptMode),
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptMode {
    Filter,
    NewFile,
    NewFolder,
    Rename,
    ConfirmDelete,
}

#[derive(Debug, Clone)]
pub struct FileItem {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_expanded: bool,
    pub children: Option<Vec<FileItem>>,
}

impl FileItem {
    pub fn new(path: PathBuf) -> Self {
        let is_dir = path.is_dir();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());

        Self {
            path,
            name,
            is_dir,
            is_expanded: false,
            children: None,
        }
    }

    pub fn load_children(&mut self) {
        if !self.is_dir {
            return;
        }

        let mut entries = Vec::new();
        if let Ok(dir_entries) = fs::read_dir(&self.path) {
            for entry in dir_entries.flatten() {
                let p = entry.path();
                entries.push(FileItem::new(p));
            }
        }

        // Sort: directories first, then alphabetical (case-insensitive)
        entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });

        self.children = Some(entries);
    }
}

#[derive(Debug, Clone)]
pub struct FlatItem {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
    pub is_expanded: bool,
}

/// What a key means while the drawer owns the keyboard.
///
/// The drawer is open and focused: `Ctrl+B` still closes it and the tab
/// shortcuts still switch tabs, but everything else belongs to the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerRoute {
    /// `Ctrl+B`: close the drawer and hand the keyboard back to the pane.
    Close,
    /// `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Ctrl+PageUp`, `Ctrl+PageDown`: the drawer
    /// does not take the tab shortcuts away from the client.
    SwitchTabs,
    /// Anything else belongs to the tree, its menu or its prompt.
    Navigate,
    /// Not a keystroke: Windows sends a `Release` for every press, and acting on
    /// it too would run every action twice.
    Ignore,
}

/// Classify a raw key event for a drawer that is open and focused.
pub fn drawer_route(event: &KeyEvent) -> DrawerRoute {
    if !is_key_press(event) {
        return DrawerRoute::Ignore;
    }

    // On Windows AltGr is reported as CONTROL | ALT. It types characters, so a
    // 'b' produced that way is not `Ctrl+B` and '×' is not a shortcut.
    if event.modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return DrawerRoute::Navigate;
    }

    let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
    if ctrl && event.code == KeyCode::Char('b') {
        return DrawerRoute::Close;
    }

    // BackTab and Shift+Tab land here too, as they always have; whatever the
    // pane would do with them is decided below the drawer, not by it.
    if (ctrl && event.code == KeyCode::Tab)
        || event.code == KeyCode::BackTab
        || (event.modifiers.contains(KeyModifiers::SHIFT) && event.code == KeyCode::Tab)
        || (ctrl && (event.code == KeyCode::PageDown || event.code == KeyCode::PageUp))
    {
        return DrawerRoute::SwitchTabs;
    }

    DrawerRoute::Navigate
}

pub enum SidebarAction {
    None,
    InsertPath(String),
    OpenEditor(String),
    CopyClipboard(String),
    Status(String),
    NeedsRender,
}

pub struct Sidebar {
    pub open: bool,
    pub width: u16,
    pub root_path: PathBuf,
    pub is_pinned: bool,
    pub items: Vec<FileItem>,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub focus: FocusTarget,
    pub menu_selected_idx: usize,
    /// Set through `set_filter`/`clear_filter`, which keep the cached list in
    /// sync with it.
    filter: String,
    pub prompt_input: String,
    pub preview_content: Option<Vec<String>>,
    pub status_msg: Option<String>,
    /// Whether `items` has ever been read from disk. The sidebar starts closed,
    /// and reading the directory on startup and again on every tab switch was
    /// disk I/O for a panel nobody was looking at.
    loaded: bool,
    /// `items` and `filter` flattened for display. It is derived state, rebuilt
    /// whenever either one changes: `flattened()` is read once per rendered
    /// frame, and cloning every path and name there cost allocations at 60 FPS.
    flat: Vec<FlatItem>,
}

impl Sidebar {
    pub fn new(initial_path: PathBuf) -> Self {
        Self {
            open: false,
            width: 28,
            root_path: initial_path,
            is_pinned: false,
            items: Vec::new(),
            selected_idx: 0,
            scroll_offset: 0,
            focus: FocusTarget::Terminal,
            menu_selected_idx: 0,
            filter: String::new(),
            prompt_input: String::new(),
            preview_content: None,
            status_msg: None,
            loaded: false,
            flat: Vec::new(),
        }
    }

    /// Open or close the sidebar, reading the tree the first time it is shown.
    pub fn set_open(&mut self, open: bool) {
        self.open = open;
        if open {
            self.ensure_loaded();
        }
    }

    /// Read the tree if it has not been read yet.
    pub fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.load_root();
        }
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Replace the filter and rebuild the cached list it affects.
    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.rebuild_flat();
    }

    /// Drop the filter and rebuild the cached list it affects.
    pub fn clear_filter(&mut self) {
        if !self.filter.is_empty() {
            self.filter.clear();
            self.rebuild_flat();
        }
    }

    pub fn effective_width(&self, total_cols: u16) -> u16 {
        let max_w = (total_cols * 35) / 100;
        self.width.min(max_w).max(15)
    }

    pub fn set_root(&mut self, new_root: PathBuf) {
        if self.is_pinned || self.root_path == new_root || !new_root.is_dir() {
            return;
        }
        self.root_path = new_root;
        self.selected_idx = 0;
        self.scroll_offset = 0;
        // While the sidebar is closed the new root is only remembered; the tree
        // is read when it is first shown.
        if self.loaded {
            self.load_root();
        } else {
            self.flat.clear();
        }
    }

    pub fn load_root(&mut self) {
        let mut root_item = FileItem::new(self.root_path.clone());
        root_item.load_children();
        self.items = root_item.children.unwrap_or_default();
        self.loaded = true;
        self.rebuild_flat();
    }

    pub fn refresh(&mut self) {
        // Collect currently expanded paths
        let mut expanded = Vec::new();
        self.collect_expanded(&self.items, &mut expanded);

        self.load_root();
        Self::restore_expanded(&mut self.items, &expanded);
        self.rebuild_flat();
    }

    fn collect_expanded(&self, items: &[FileItem], expanded: &mut Vec<PathBuf>) {
        for it in items {
            if it.is_dir && it.is_expanded {
                expanded.push(it.path.clone());
                if let Some(ref ch) = it.children {
                    self.collect_expanded(ch, expanded);
                }
            }
        }
    }

    fn restore_expanded(items: &mut [FileItem], expanded: &[PathBuf]) {
        for it in items.iter_mut() {
            if it.is_dir && expanded.contains(&it.path) {
                it.is_expanded = true;
                it.load_children();
                if let Some(ref mut ch) = it.children {
                    Self::restore_expanded(ch, expanded);
                }
            }
        }
    }

    /// The cached flat list. Rebuilt by every mutation of the tree or the
    /// filter, never on read.
    pub fn flattened(&self) -> &[FlatItem] {
        &self.flat
    }

    /// Recompute the flat list from `items` and `filter`.
    pub fn rebuild_flat(&mut self) {
        let mut result = Vec::new();
        let filter_lower = self.filter.to_lowercase();
        self.flatten_recursive(&self.items, 0, &filter_lower, &mut result);
        self.flat = result;
    }

    fn flatten_recursive(
        &self,
        items: &[FileItem],
        depth: usize,
        filter: &str,
        acc: &mut Vec<FlatItem>,
    ) {
        for it in items {
            let matches_filter = filter.is_empty() || it.name.to_lowercase().contains(filter);

            if matches_filter || (it.is_dir && it.is_expanded) {
                acc.push(FlatItem {
                    path: it.path.clone(),
                    name: it.name.clone(),
                    is_dir: it.is_dir,
                    depth,
                    is_expanded: it.is_expanded,
                });
            }

            if it.is_dir && it.is_expanded {
                if let Some(ref children) = it.children {
                    self.flatten_recursive(children, depth + 1, filter, acc);
                }
            }
        }
    }

    pub fn selected_item(&self) -> Option<FlatItem> {
        let flat = self.flattened();
        flat.get(self.selected_idx).cloned()
    }

    pub fn relative_path_str(&self, target: &Path) -> String {
        if let Ok(rel) = target.strip_prefix(&self.root_path) {
            let s = rel.to_string_lossy().to_string();
            if s.is_empty() {
                ".".to_string()
            } else {
                s
            }
        } else {
            target.to_string_lossy().to_string()
        }
    }

    pub fn handle_key(&mut self, event: KeyEvent) -> SidebarAction {
        // The drawer's own entry point enforces the rule, so every caller gets
        // it: a release is not a keystroke.
        if !is_key_press(&event) {
            return SidebarAction::None;
        }
        let action = self.handle_key_inner(event);
        // Keystrokes are rare next to frames, and every key that edits the tree
        // or the filter has to leave the cached list consistent.
        self.rebuild_flat();
        action
    }

    fn handle_key_inner(&mut self, event: KeyEvent) -> SidebarAction {
        match self.focus {
            FocusTarget::Terminal => SidebarAction::None,

            FocusTarget::Sidebar => self.handle_sidebar_nav_key(event),

            FocusTarget::SidebarMenu => self.handle_menu_key(event),

            FocusTarget::Prompt(mode) => self.handle_prompt_key(event, mode),

            FocusTarget::Preview => {
                match event.code {
                    KeyCode::Esc | KeyCode::Char('p') | KeyCode::Char('q') => {
                        self.focus = FocusTarget::Sidebar;
                        self.preview_content = None;
                        SidebarAction::NeedsRender
                    }
                    _ => SidebarAction::None,
                }
            }
        }
    }

    fn handle_sidebar_nav_key(&mut self, event: KeyEvent) -> SidebarAction {
        match event.code {
            KeyCode::Esc => {
                self.focus = FocusTarget::Terminal;
                SidebarAction::NeedsRender
            }

            KeyCode::Char('j') | KeyCode::Down => {
                let flat_len = self.flattened().len();
                if flat_len > 0 && self.selected_idx + 1 < flat_len {
                    self.selected_idx += 1;
                }
                SidebarAction::NeedsRender
            }

            KeyCode::Char('k') | KeyCode::Up => {
                if self.selected_idx > 0 {
                    self.selected_idx -= 1;
                }
                SidebarAction::NeedsRender
            }

            KeyCode::Char('l') | KeyCode::Right => {
                self.toggle_or_expand_selected(true);
                SidebarAction::NeedsRender
            }

            KeyCode::Char('h') | KeyCode::Left => {
                self.collapse_or_parent();
                SidebarAction::NeedsRender
            }

            KeyCode::Enter => {
                if let Some(item) = self.selected_item() {
                    if item.is_dir {
                        self.toggle_or_expand_selected(false);
                        SidebarAction::NeedsRender
                    } else {
                        self.menu_selected_idx = 0;
                        self.focus = FocusTarget::SidebarMenu;
                        SidebarAction::NeedsRender
                    }
                } else {
                    SidebarAction::None
                }
            }

            KeyCode::Char('m') => {
                if self.selected_item().is_some() {
                    self.menu_selected_idx = 0;
                    self.focus = FocusTarget::SidebarMenu;
                    SidebarAction::NeedsRender
                } else {
                    SidebarAction::None
                }
            }

            KeyCode::Char('/') => {
                self.prompt_input = self.filter().to_string();
                self.focus = FocusTarget::Prompt(PromptMode::Filter);
                SidebarAction::NeedsRender
            }

            KeyCode::Char('p') => {
                if let Some(item) = self.selected_item() {
                    if !item.is_dir {
                        self.load_preview(&item.path);
                        self.focus = FocusTarget::Preview;
                        return SidebarAction::NeedsRender;
                    }
                }
                SidebarAction::None
            }

            KeyCode::Char('P') => {
                self.is_pinned = !self.is_pinned;
                let status = if self.is_pinned { "Root pinned" } else { "Root unpinned (following tabs)" };
                SidebarAction::Status(status.to_string())
            }

            KeyCode::Char('R') => {
                self.refresh();
                SidebarAction::Status("Sidebar refreshed".to_string())
            }

            KeyCode::Tab => {
                self.focus = FocusTarget::Terminal;
                SidebarAction::NeedsRender
            }

            _ => SidebarAction::None,
        }
    }

    fn toggle_or_expand_selected(&mut self, expand_only: bool) {
        if let Some(item) = self.selected_item() {
            if item.is_dir {
                Self::toggle_dir_path(&mut self.items, &item.path, expand_only);
            }
        }
    }

    fn toggle_dir_path(items: &mut [FileItem], target: &Path, expand_only: bool) -> bool {
        for it in items.iter_mut() {
            if it.path == target {
                if expand_only {
                    if !it.is_expanded {
                        it.is_expanded = true;
                        it.load_children();
                    }
                } else {
                    it.is_expanded = !it.is_expanded;
                    if it.is_expanded && it.children.is_none() {
                        it.load_children();
                    }
                }
                return true;
            }
            if it.is_dir && it.is_expanded {
                if let Some(ref mut ch) = it.children {
                    if Self::toggle_dir_path(ch, target, expand_only) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn collapse_or_parent(&mut self) {
        if let Some(item) = self.selected_item() {
            if item.is_dir && item.is_expanded {
                Self::toggle_dir_path(&mut self.items, &item.path, false);
            } else if item.depth > 0 {
                // Jump to parent folder
                let flat = self.flattened();
                let current_depth = item.depth;
                for i in (0..self.selected_idx).rev() {
                    if flat[i].depth < current_depth && flat[i].is_dir {
                        self.selected_idx = i;
                        break;
                    }
                }
            }
        }
    }

    fn handle_menu_key(&mut self, event: KeyEvent) -> SidebarAction {
        let menu_options_count = 8;

        match event.code {
            KeyCode::Esc => {
                self.focus = FocusTarget::Sidebar;
                SidebarAction::NeedsRender
            }

            KeyCode::Char('j') | KeyCode::Down => {
                self.menu_selected_idx = (self.menu_selected_idx + 1) % menu_options_count;
                SidebarAction::NeedsRender
            }

            KeyCode::Char('k') | KeyCode::Up => {
                self.menu_selected_idx = (self.menu_selected_idx + menu_options_count - 1) % menu_options_count;
                SidebarAction::NeedsRender
            }

            KeyCode::Char(c @ '1'..='8') => {
                let idx = (c as u8 - b'1') as usize;
                self.execute_menu_action(idx)
            }

            KeyCode::Enter => {
                self.execute_menu_action(self.menu_selected_idx)
            }

            _ => SidebarAction::None,
        }
    }

    fn execute_menu_action(&mut self, action_idx: usize) -> SidebarAction {
        self.focus = FocusTarget::Sidebar;

        let item = match self.selected_item() {
            Some(it) => it,
            None => return SidebarAction::None,
        };

        let rel_path = self.relative_path_str(&item.path);

        match action_idx {
            0 => {
                // 1. Insert path in active terminal
                let escaped = if rel_path.contains(' ') {
                    format!("\"{}\" ", rel_path)
                } else {
                    format!("{} ", rel_path)
                };
                SidebarAction::InsertPath(escaped)
            }
            1 => {
                // 2. Open in editor (nvim)
                let cmd = format!("nvim \"{}\"\r", rel_path);
                SidebarAction::OpenEditor(cmd)
            }
            2 => {
                // 3. New file...
                self.prompt_input.clear();
                self.focus = FocusTarget::Prompt(PromptMode::NewFile);
                SidebarAction::NeedsRender
            }
            3 => {
                // 4. New folder...
                self.prompt_input.clear();
                self.focus = FocusTarget::Prompt(PromptMode::NewFolder);
                SidebarAction::NeedsRender
            }
            4 => {
                // 5. Rename...
                self.prompt_input = item.name.clone();
                self.focus = FocusTarget::Prompt(PromptMode::Rename);
                SidebarAction::NeedsRender
            }
            5 => {
                // 6. Delete...
                self.prompt_input.clear();
                self.focus = FocusTarget::Prompt(PromptMode::ConfirmDelete);
                SidebarAction::NeedsRender
            }
            6 => {
                // 7. Copy path to clipboard
                SidebarAction::CopyClipboard(rel_path)
            }
            7 => {
                // 8. Quick preview
                if !item.is_dir {
                    self.load_preview(&item.path);
                    self.focus = FocusTarget::Preview;
                    SidebarAction::NeedsRender
                } else {
                    SidebarAction::Status("Cannot preview directory".to_string())
                }
            }
            _ => SidebarAction::None,
        }
    }

    fn handle_prompt_key(&mut self, event: KeyEvent, mode: PromptMode) -> SidebarAction {
        match event.code {
            KeyCode::Esc => {
                self.focus = FocusTarget::Sidebar;
                if mode == PromptMode::Filter {
                    self.clear_filter();
                }
                SidebarAction::NeedsRender
            }

            KeyCode::Enter => {
                self.focus = FocusTarget::Sidebar;
                self.execute_prompt_confirm(mode)
            }

            KeyCode::Backspace => {
                self.prompt_input.pop();
                if mode == PromptMode::Filter {
                    self.set_filter(self.prompt_input.clone());
                    self.selected_idx = 0;
                }
                SidebarAction::NeedsRender
            }

            KeyCode::Char(c) => {
                if mode == PromptMode::ConfirmDelete {
                    if c == 'y' || c == 'Y' {
                        self.focus = FocusTarget::Sidebar;
                        return self.execute_delete();
                    } else {
                        self.focus = FocusTarget::Sidebar;
                        return SidebarAction::Status("Delete cancelled".to_string());
                    }
                }

                self.prompt_input.push(c);
                if mode == PromptMode::Filter {
                    self.set_filter(self.prompt_input.clone());
                    self.selected_idx = 0;
                }
                SidebarAction::NeedsRender
            }

            _ => SidebarAction::None,
        }
    }

    fn execute_prompt_confirm(&mut self, mode: PromptMode) -> SidebarAction {
        let input = self.prompt_input.trim().to_string();
        if input.is_empty() && mode != PromptMode::Filter {
            return SidebarAction::Status("Cancelled (empty input)".to_string());
        }

        let base_dir = match self.selected_item() {
            Some(it) => {
                if it.is_dir {
                    it.path
                } else {
                    it.path.parent().unwrap_or(&self.root_path).to_path_buf()
                }
            }
            None => self.root_path.clone(),
        };

        match mode {
            PromptMode::Filter => {
                self.set_filter(input);
                self.selected_idx = 0;
                SidebarAction::NeedsRender
            }
            PromptMode::NewFile => {
                let target = base_dir.join(&input);
                if target.exists() {
                    SidebarAction::Status("Error: File already exists".to_string())
                } else {
                    match fs::File::create(&target) {
                        Ok(_) => {
                            self.refresh();
                            SidebarAction::Status(format!("Created file: {}", input))
                        }
                        Err(e) => SidebarAction::Status(format!("Create error: {}", e)),
                    }
                }
            }
            PromptMode::NewFolder => {
                let target = base_dir.join(&input);
                if target.exists() {
                    SidebarAction::Status("Error: Folder already exists".to_string())
                } else {
                    match fs::create_dir_all(&target) {
                        Ok(_) => {
                            self.refresh();
                            SidebarAction::Status(format!("Created folder: {}", input))
                        }
                        Err(e) => SidebarAction::Status(format!("Create error: {}", e)),
                    }
                }
            }
            PromptMode::Rename => {
                if let Some(item) = self.selected_item() {
                    let parent = item.path.parent().unwrap_or(&self.root_path);
                    let target = parent.join(&input);
                    match fs::rename(&item.path, &target) {
                        Ok(_) => {
                            self.refresh();
                            SidebarAction::Status(format!("Renamed to: {}", input))
                        }
                        Err(e) => SidebarAction::Status(format!("Rename error: {}", e)),
                    }
                } else {
                    SidebarAction::None
                }
            }
            PromptMode::ConfirmDelete => self.execute_delete(),
        }
    }

    fn execute_delete(&mut self) -> SidebarAction {
        if let Some(item) = self.selected_item() {
            let res = if item.is_dir {
                fs::remove_dir_all(&item.path)
            } else {
                fs::remove_file(&item.path)
            };

            match res {
                Ok(_) => {
                    self.refresh();
                    if self.selected_idx > 0 {
                        self.selected_idx -= 1;
                    }
                    SidebarAction::Status(format!("Deleted: {}", item.name))
                }
                Err(e) => SidebarAction::Status(format!("Delete error: {}", e)),
            }
        } else {
            SidebarAction::None
        }
    }

    fn load_preview(&mut self, path: &Path) {
        if let Ok(bytes) = fs::read(path) {
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<String> = text.lines().take(40).map(|s| s.to_string()).collect();
            self.preview_content = Some(lines);
        } else {
            self.preview_content = Some(vec!["[Error reading file preview]".to_string()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_effective_width() {
        let sb = Sidebar::new(PathBuf::from("."));
        // Cols = 100 -> 35% is 35. Width is 28 -> min(35, 28) = 28.
        assert_eq!(sb.effective_width(100), 28);

        // Cols = 50 -> 35% is 17. Width is 28 -> min(17, 28) = 17.
        assert_eq!(sb.effective_width(50), 17);

        // Cols = 30 -> 35% is 10. Clamped to min 15.
        assert_eq!(sb.effective_width(30), 15);
    }

    #[test]
    fn test_tree_flatten_and_filter() {
        let temp_dir = std::env::temp_dir().join(format!("hc_test_sidebar_{}", std::process::id()));
        let _ = fs::create_dir_all(&temp_dir);
        let _ = fs::File::create(temp_dir.join("alpha.txt"));
        let _ = fs::File::create(temp_dir.join("beta.rs"));
        let sub = temp_dir.join("subfolder");
        let _ = fs::create_dir_all(&sub);
        let _ = fs::File::create(sub.join("gamma.md"));

        let mut sb = Sidebar::new(temp_dir.clone());
        sb.ensure_loaded();
        let flat = sb.flattened();
        // subfolder (dir) + alpha.txt + beta.rs = 3 items initially
        assert_eq!(flat.len(), 3);
        assert_eq!(flat[0].name, "subfolder");
        assert!(flat[0].is_dir);

        // Test filter
        sb.set_filter("beta".to_string());
        let filtered = sb.flattened();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "beta.rs");

        // Clean up
        let _ = fs::remove_dir_all(&temp_dir);
    }

    /// The sidebar starts closed, so neither the constructor nor a root change
    /// may touch the disk until it is actually shown.
    #[test]
    fn nothing_is_read_until_the_sidebar_is_opened() {
        let temp_dir = std::env::temp_dir().join(format!("hc_test_lazy_{}", std::process::id()));
        let _ = fs::create_dir_all(&temp_dir);
        let _ = fs::File::create(temp_dir.join("one.txt"));
        let other_dir = std::env::temp_dir().join(format!("hc_test_lazy_other_{}", std::process::id()));
        let _ = fs::create_dir_all(&other_dir);
        let _ = fs::File::create(other_dir.join("two.txt"));

        let mut sb = Sidebar::new(temp_dir.clone());
        assert!(sb.items.is_empty(), "constructing the sidebar must not read the directory");
        assert_eq!(sb.root_path, temp_dir);

        // A tab switch while closed only records the new root.
        sb.set_root(other_dir.clone());
        assert_eq!(sb.root_path, other_dir);
        assert!(sb.items.is_empty(), "changing the root while closed must not read the directory");

        // Opening it reads the root that is current by then.
        sb.set_open(true);
        let names: Vec<String> = sb.flattened().iter().map(|i| i.name.clone()).collect();
        assert_eq!(names, vec!["two.txt".to_string()]);

        let _ = fs::remove_dir_all(&temp_dir);
        let _ = fs::remove_dir_all(&other_dir);
    }

    #[test]
    fn test_navigation_and_menu() {
        let temp_dir = std::env::temp_dir().join(format!("hc_test_nav_{}", std::process::id()));
        let _ = fs::create_dir_all(&temp_dir);
        let _ = fs::File::create(temp_dir.join("file1.txt"));
        let _ = fs::File::create(temp_dir.join("file2.txt"));

        let mut sb = Sidebar::new(temp_dir.clone());
        sb.ensure_loaded();
        sb.focus = FocusTarget::Sidebar;

        // Move down with 'j'
        sb.handle_key(KeyEvent::new(KeyCode::Char('j'), crossterm::event::KeyModifiers::NONE));
        assert_eq!(sb.selected_idx, 1);

        // Open menu with 'm'
        sb.handle_key(KeyEvent::new(KeyCode::Char('m'), crossterm::event::KeyModifiers::NONE));
        assert_eq!(sb.focus, FocusTarget::SidebarMenu);

        // Esc closes menu
        sb.handle_key(KeyEvent::new(KeyCode::Esc, crossterm::event::KeyModifiers::NONE));
        assert_eq!(sb.focus, FocusTarget::Sidebar);

        // Clean up
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
