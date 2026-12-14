//! Install GIO monitors in small batches on the owning main context. A burst
//! of events from Syncthing needs at most one refresh per interval.
use super::Sidebar;
use adw::prelude::*;
use gtk4::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Change {
    #[default]
    Ignore,
    Content,
    Library,
}

fn classify(root: &Path, path: &Path) -> Change {
    let Ok(relative) = path.strip_prefix(root) else {
        return Change::Ignore;
    };
    let Some(name) = relative.file_name().and_then(|v| v.to_str()) else {
        return Change::Library;
    };
    if name == ".trash" {
        return Change::Library;
    }
    if name.starts_with('.') || name.ends_with(".snotes-tmp") {
        return Change::Ignore;
    }
    if name.contains(".sync-conflict-") {
        return Change::Library;
    }
    let is_ink = relative.components().count() == 5
        && relative
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|s| s == "ink");
    if name == "transcript.md" || is_ink {
        return Change::Content;
    }
    Change::Library
}

#[derive(Default)]
pub(super) struct Watches {
    folders: RefCell<HashMap<PathBuf, gio::FileMonitor>>,
    installing: RefCell<Option<glib::SourceId>>,
    timer: RefCell<Option<glib::SourceId>>,
    pending: Cell<Change>,
}

impl Watches {
    fn cancel(&self) {
        for source in [&self.installing, &self.timer] {
            if let Some(id) = source.borrow_mut().take() {
                id.remove();
            }
        }
        for (_, monitor) in self.folders.borrow_mut().drain() {
            monitor.cancel();
        }
        self.pending.set(Change::Ignore);
    }
}

impl Sidebar {
    pub(super) fn watch_lifetime(&self) {
        let weak = Rc::downgrade(&self.inner);
        self.inner.root.connect_root_notify(move |widget| {
            if widget.root().is_none() {
                if let Some(inner) = weak.upgrade() {
                    inner.watches.cancel();
                }
            }
        });
    }

    pub(super) fn watch_folders(&self, dirs: Vec<PathBuf>) {
        if self.inner.root.root().is_none() {
            return;
        }
        let watches = &self.inner.watches;
        if let Some(id) = watches.installing.borrow_mut().take() {
            id.remove();
        }
        let mut wanted: HashSet<_> = dirs.into_iter().collect();
        watches.folders.borrow_mut().retain(|dir, monitor| {
            if wanted.remove(dir) && !monitor.is_cancelled() {
                return true;
            }
            monitor.cancel();
            false
        });
        if wanted.is_empty() {
            return;
        }
        let mut missing = wanted.into_iter();
        let weak = Rc::downgrade(&self.inner);
        let install = glib::idle_add_local(move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            for _ in 0..12 {
                let Some(path) = missing.next() else {
                    inner.watches.installing.borrow_mut().take();
                    return glib::ControlFlow::Break;
                };
                let Ok(monitor) = gio::File::for_path(&path)
                    .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
                else {
                    continue;
                };
                let weak = weak.clone();
                monitor.connect_changed(move |_, file, other, _| {
                    let Some(inner) = weak.upgrade() else {
                        return;
                    };
                    let change = std::iter::once(file)
                        .chain(other)
                        .filter_map(gio::prelude::FileExt::path)
                        .map(|p| classify(inner.lib.root(), &p))
                        .max()
                        .unwrap_or_default();
                    Sidebar { inner }.changed(change);
                });
                inner.watches.folders.borrow_mut().insert(path, monitor);
            }
            glib::ControlFlow::Continue
        });
        *watches.installing.borrow_mut() = Some(install);
    }

    fn changed(&self, change: Change) {
        if change == Change::Ignore {
            return;
        }
        let watches = &self.inner.watches;
        watches.pending.set(change.max(watches.pending.get()));
        if watches.timer.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(&self.inner);
        let timer = glib::timeout_add_local_once(Duration::from_millis(220), move || {
            if let Some(inner) = weak.upgrade() {
                inner.watches.timer.borrow_mut().take();
                let pending = inner.watches.pending.take();
                let sidebar = Sidebar { inner };
                if pending == Change::Library {
                    sidebar.refresh();
                }
                sidebar.invalidate_search();
            }
        });
        *watches.timer.borrow_mut() = Some(timer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_navigation_changes_need_a_full_rescan() {
        let root = Path::new("lib");
        let change = |p: &str| classify(root, &root.join(p));
        for p in [
            ".cache",
            ".stignore",
            "nb/s/p/.1.snotes-tmp",
            "nb/s/p/.resolved",
        ] {
            assert_eq!(change(p), Change::Ignore);
        }
        for p in [
            "nb/s/p/transcript.md",
            "nb/s/p/ink/row-0001.json",
            "nb/s/p/ink/free.json",
        ] {
            assert_eq!(change(p), Change::Content);
        }
        for p in [
            "nb",
            "nb/section",
            "nb/s/p/page.json",
            "nb/s/p/ink/free.sync-conflict-1.json",
            ".trash",
        ] {
            assert_eq!(change(p), Change::Library);
        }
    }
}
