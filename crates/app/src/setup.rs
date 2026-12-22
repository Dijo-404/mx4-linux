//! What an instance of the window works with: the user's files and mouse, or the preview's.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use mx4_core::config::DesktopConfigStore;
use mx4_core::execute::Executor;
use mx4_core::profiles::{ProfileStore, RememberedSettingsStore, integration_intent_path};
use mx4_core::reporting::reporting_dir;
use tempfile::TempDir;

use crate::applications;
use crate::backend::Backend;
use crate::background::Mailbox;
use crate::controller::Message;
use crate::device_process::DeviceProcess;

/// Every path and process is here, so that a test can never reach the user's by accident.
pub struct Setup {
    pub demo: bool,
    pub desktop: DesktopConfigStore,
    pub profiles: ProfileStore,
    pub intent: PathBuf,
    pub backend: Backend,
    pub process: Arc<DeviceProcess>,
    pub mailbox: Arc<Mailbox<Message>>,
    pub executor: Arc<Executor>,
    /// Holds the files of the preview and deletes them at its end.
    pub directory: Option<TempDir>,
}

impl Setup {
    pub fn user() -> Self {
        let (process, mailbox) = device();
        Self {
            demo: false,
            desktop: DesktopConfigStore::default(),
            profiles: ProfileStore::default(),
            intent: integration_intent_path(),
            backend: Backend::new(
                process.clone(),
                RememberedSettingsStore::default(),
                reporting_dir(),
            ),
            process,
            mailbox,
            executor: Arc::new(Executor::new(applications::launch)),
            directory: None,
        }
    }

    /// The preview keeps its own throwaway files and never opens the user's, nor a mouse.
    pub fn demo() -> Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("mx4-linux-demo-")
            .tempdir()
            .context("Cannot create the files of the preview")?;
        let file = |name: &str| Path::join(directory.path(), name);
        let (process, mailbox) = device();
        let remembered = RememberedSettingsStore::new(file("remembered.json"));
        Ok(Self {
            demo: true,
            desktop: DesktopConfigStore::new(file("desktop.json")),
            profiles: ProfileStore::new(file("profiles.json")),
            intent: file("integration.json"),
            backend: Backend::demo(remembered, file("reporting")),
            process,
            mailbox,
            executor: Arc::new(Executor::new(applications::launch)),
            directory: Some(directory),
        })
    }
}

/// The device process, not started yet, and the queue of its events.
fn device() -> (Arc<DeviceProcess>, Arc<Mailbox<Message>>) {
    let mailbox = Arc::new(Mailbox::default());
    let sink = mailbox.clone();
    let process = DeviceProcess::new(move |message| sink.push(Message::Device(message)));
    (Arc::new(process), mailbox)
}
