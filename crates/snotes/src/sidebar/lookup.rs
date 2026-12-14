//! Search metadata immediately; match slide text, handwriting and typed notes
//! off the GTK loop. One active job per sidebar, with latest-query semantics.
use super::{rows::RowKind, Sidebar};
use crate::search::{self, ContentHit, PageText};
use adw::prelude::*;
use gtk4::{gio, glib};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

pub(super) const BATCH: usize = 40;

#[derive(Default)]
pub(super) struct Lookup {
    index: RefCell<Option<Arc<Vec<PageText>>>>,
    revision: Cell<u64>,
    busy: Cell<bool>,
    open_first: Cell<bool>,
    pub(super) hits: RefCell<Option<Vec<ContentHit>>>,
    pub(super) titles: Cell<usize>,
    pub(super) results: Cell<usize>,
}

// Stop after one extra match, enough to show "More results". Never allocate
// snippets for the rest of a library when the user enters a common word.
fn matches(index: &[PageText], query: &str, limit: usize) -> Vec<ContentHit> {
    index
        .iter()
        .flat_map(|p| search::search(std::slice::from_ref(p), query))
        .take(limit + 1)
        .collect()
}

impl Sidebar {
    pub(super) fn connect_search(&self) {
        let this = self.clone();
        self.inner.search.connect_activate(move |entry| {
            // Enter can precede GTK's delayed search-changed signal.
            this.set_query(entry.text().as_str());
            this.open_first_result();
        });
        let this = self.clone();
        self.inner
            .search
            .connect_search_changed(move |entry| this.set_query(entry.text().as_str()));
    }

    fn open_first_result(&self) {
        let index = self
            .inner
            .rows
            .borrow()
            .iter()
            .position(|r| matches!(r, RowKind::Page(_) | RowKind::Found(..)));
        if let Some(row) = index.and_then(|i| self.inner.list.row_at_index(i as i32)) {
            self.row_activated(&row);
            self.inner.canvas.grab_focus();
        } else if self.inner.lookup.busy.get() {
            self.inner.lookup.open_first.set(true);
        }
    }

    fn set_query(&self, text: &str) {
        if self.inner.query.borrow().as_str() == text {
            return;
        }
        let lookup = &self.inner.lookup;
        *self.inner.query.borrow_mut() = text.to_string();
        lookup.titles.set(BATCH);
        lookup.results.set(BATCH);
        lookup.open_first.set(false);
        lookup.hits.borrow_mut().take();
        if text.trim().is_empty() {
            self.invalidate_search();
        } else {
            self.search_content();
        }
        self.rebuild_list();
    }

    pub(super) fn invalidate_search(&self) {
        let lookup = &self.inner.lookup;
        lookup.revision.set(lookup.revision.get().wrapping_add(1));
        lookup.index.borrow_mut().take();
        lookup.hits.borrow_mut().take();
        self.search_content();
    }

    pub(super) fn search_content(&self) {
        let query = self.inner.query.borrow().clone();
        let lookup = &self.inner.lookup;
        if query.trim().is_empty() || lookup.busy.replace(true) {
            return;
        }
        let revision = lookup.revision.get();
        let limit = lookup.results.get();
        let index = lookup.index.borrow().clone();
        let snapshot = self.inner.snapshot.borrow().clone();
        let root = self.inner.lib.root().to_path_buf();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let index =
                    index.unwrap_or_else(|| Arc::new(search::build_index(&snapshot, &root)));
                let hits = matches(&index, &query, limit);
                (index, hits, query)
            })
            .await;
            let lookup = &this.inner.lookup;
            lookup.busy.set(false);
            if revision != lookup.revision.get() {
                this.search_content();
                return;
            }
            match result {
                Ok((index, hits, query)) => {
                    *lookup.index.borrow_mut() = Some(index);
                    if query != *this.inner.query.borrow() || limit != lookup.results.get() {
                        this.search_content();
                        return;
                    }
                    *lookup.hits.borrow_mut() = Some(hits);
                }
                Err(_) => {
                    *lookup.hits.borrow_mut() = Some(Vec::new());
                    this.toast("Could not search inside pages");
                }
            }
            this.rebuild_list();
            if lookup.open_first.take() {
                this.open_first_result();
            }
        });
    }
}
