//! Native file dialogs. macOS wants them on the main thread; elsewhere they
//! run on a worker so the window keeps drawing (and Wayland does not mark it
//! as hung).

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;
use rfd::FileDialog;

/// A dialog in progress; `T` says what the file is for.
pub struct Pending<T> {
    pub purpose: T,
    answer: Receiver<Option<PathBuf>>,
}

pub enum Answer {
    Waiting,
    Cancelled,
    Chosen(PathBuf),
}

impl<T> Pending<T> {
    fn start(
        ctx: &egui::Context,
        purpose: T,
        ask: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    ) -> Self {
        let (tx, answer) = mpsc::channel();
        if cfg!(target_os = "macos") {
            let _ = tx.send(ask());
        } else {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(ask());
                ctx.request_repaint();
            });
        }
        Self { purpose, answer }
    }

    pub fn open_file(ctx: &egui::Context, purpose: T, kind: &str, extension: &str) -> Self {
        let dialog = FileDialog::new()
            .add_filter(kind, &[extension])
            .add_filter("All files", &["*"]);
        Self::start(ctx, purpose, move || dialog.pick_file())
    }

    pub fn save_file(ctx: &egui::Context, purpose: T, name: &str) -> Self {
        let dialog = FileDialog::new().set_file_name(name);
        Self::start(ctx, purpose, move || dialog.save_file())
    }

    pub fn folder(ctx: &egui::Context, purpose: T, title: &str) -> Self {
        let dialog = FileDialog::new().set_title(title);
        Self::start(ctx, purpose, move || dialog.pick_folder())
    }

    pub fn poll(&self) -> Answer {
        match self.answer.try_recv() {
            Ok(Some(path)) => Answer::Chosen(path),
            Ok(None) | Err(TryRecvError::Disconnected) => Answer::Cancelled,
            Err(TryRecvError::Empty) => Answer::Waiting,
        }
    }
}
