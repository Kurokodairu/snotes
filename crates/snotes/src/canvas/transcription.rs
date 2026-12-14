//! Background transcription of the open page: once it is saved and the pen
//! has rested for [`IDLE_DELAY`], the page folder is transcribed on a worker
//! (`transcript::run_page`). Quiet by design: the status chip says
//! "Transcribing…" while it runs, failures go to stderr and are retried
//! after the next change.

use super::Canvas;
use crate::transcribe;
use crate::transcript::{self, Outcome, IDLE_DELAY};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gio, glib};
use std::path::PathBuf;

impl Canvas {
    /// The menu switch "Transcribe handwriting".
    pub fn set_transcribe(&self, on: bool) {
        self.imp().transcribe_on.set(on);
        if on {
            self.schedule_transcription();
        } else {
            self.cancel_transcription_timer();
        }
    }

    fn transcription_wanted(&self) -> bool {
        self.imp().transcribe_on.get() && transcribe::configuration_error().is_none()
    }

    /// The page was saved: transcribe it once the pen has rested.
    pub(super) fn schedule_transcription(&self) {
        if !self.transcription_wanted() {
            return;
        }
        let Some(page) = self.page_path() else { return };
        self.cancel_transcription_timer();
        let obj = self.downgrade();
        let target = page.clone();
        let id = glib::timeout_add_local_once(IDLE_DELAY, move || {
            if let Some(obj) = obj.upgrade() {
                obj.imp().transcribe_timer.borrow_mut().take();
                obj.transcribe(target);
            }
        });
        *self.imp().transcribe_timer.borrow_mut() = Some((id, page));
    }

    /// The pen is busy again (or transcription was switched off).
    pub(super) fn cancel_transcription_timer(&self) {
        if let Some((id, _)) = self.imp().transcribe_timer.borrow_mut().take() {
            id.remove();
        }
    }

    /// Save the page that is being left; if it changed since its last run
    /// (a run was waiting, or edits were not saved yet), transcribe it now.
    pub(super) fn leave_page(&self) -> bool {
        let imp = self.imp();
        let waiting = imp.transcribe_timer.borrow_mut().take().map(|(id, page)| {
            id.remove();
            page
        });
        let unsaved = (imp.dirty.get() || imp.saving.get())
            .then(|| self.page_path())
            .flatten();
        if !self.save_blocking() {
            return false;
        }
        if let Some(page) = waiting.or(unsaved) {
            if self.transcription_wanted() {
                self.transcribe(page);
            }
        }
        true
    }

    /// Start a run for `page`, or have the running one go once more.
    fn transcribe(&self, page: PathBuf) {
        if self.imp().transcribe_queue.borrow_mut().request(&page) {
            self.run_transcription(page);
        }
    }

    fn run_transcription(&self, page: PathBuf) {
        let imp = self.imp();
        if !imp.dirty.get() && !imp.saving.get() && self.has_page() {
            self.status("Transcribing…");
        }
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let job = page.clone();
            let result = gio::spawn_blocking(move || {
                let t = transcribe::configured(&transcript::model());
                let mut first_error = None;
                let report = transcript::run_page(&job, t.as_ref(), &mut |block, outcome| {
                    if let Outcome::Failed(e) = outcome {
                        first_error.get_or_insert_with(|| format!("{}: {e}", block.key.heading()));
                    }
                });
                (report, first_error)
            })
            .await;
            match &result {
                Ok((Ok(r), Some(e))) => eprintln!(
                    "transcription of {}: {} of {} blocks failed ({e}); retried after the next change",
                    page.display(),
                    r.failed,
                    r.blocks
                ),
                Ok((Err(e), _)) => eprintln!("transcription of {}: {e}", page.display()),
                Err(_) => eprintln!("transcription of {}: internal error", page.display()),
                _ => {}
            }
            let Some(obj) = obj.upgrade() else { return };
            let imp = obj.imp();
            imp.transcript_revision
                .set(imp.transcript_revision.get().wrapping_add(1));
            let again = imp.transcribe_queue.borrow_mut().finished(&page);
            if again {
                if obj.transcription_wanted() {
                    obj.run_transcription(page);
                    return;
                }
                imp.transcribe_queue.borrow_mut().finished(&page);
            }
            if !imp.dirty.get()
                && !imp.saving.get()
                && obj.has_page()
                && !imp.transcribe_queue.borrow().is_running()
            {
                obj.status_saved();
            }
        });
    }
}
