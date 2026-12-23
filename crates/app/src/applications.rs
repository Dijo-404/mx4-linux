use std::cell::RefCell;
use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, ensure};
use gtk::gio;
use gtk::gio::prelude::*;
use mx4_core::config::valid_desktop_id;

#[derive(Clone, Debug)]
pub struct Application {
    pub desktop_id: String,
    pub name: String,
    pub description: String,
    pub icon: Option<gio::Icon>,
}

pub fn installed() -> Vec<Application> {
    let applications: HashMap<_, _> = gio::AppInfo::all()
        .into_iter()
        .filter(|entry| entry.should_show())
        .filter_map(|entry| {
            let desktop_id = entry.id().filter(|id| valid_desktop_id(id))?.to_string();
            let name = [entry.display_name(), entry.name()]
                .into_iter()
                .find(|name| !name.is_empty())
                .map_or_else(|| desktop_id.clone(), String::from);
            let application = Application {
                desktop_id: desktop_id.clone(),
                name,
                description: entry.description().map(String::from).unwrap_or_default(),
                icon: entry.icon(),
            };
            Some((desktop_id, application))
        })
        .collect();
    let mut applications: Vec<_> = applications.into_values().collect();
    applications.sort_by_cached_key(|application| {
        (
            application.name.to_lowercase(),
            application.desktop_id.clone(),
        )
    });
    applications
}

pub fn icon(desktop_id: &str) -> Option<gio::Icon> {
    thread_local! {
        static ICONS: RefCell<Option<HashMap<String, gio::Icon>>> = const { RefCell::new(None) };
        static MONITOR: gio::AppInfoMonitor = {
            let monitor = gio::AppInfoMonitor::get();
            monitor.connect_changed(|_| drop(ICONS.take()));
            monitor
        };
    }
    MONITOR.with(|_| ());
    ICONS.with_borrow_mut(|icons| {
        let icons = icons.get_or_insert_with(|| {
            let entries = gio::AppInfo::all().into_iter();
            entries
                .filter_map(|entry| Some((entry.id()?.into(), entry.icon()?)))
                .collect()
        });
        icons.get(desktop_id).cloned()
    })
}

pub fn launch(desktop_id: &str) -> Result<()> {
    ensure!(
        valid_desktop_id(desktop_id),
        "Choose a valid installed application."
    );
    let application = gio::AppInfo::all()
        .into_iter()
        .find(|entry| entry.id().is_some_and(|id| id == desktop_id))
        .with_context(|| {
            format!(
                "{desktop_id} is no longer installed. Choose another application in Smart Actions."
            )
        })?;
    application
        .launch(&[], gio::AppLaunchContext::NONE)
        .map_err(|error| anyhow!("Cannot open {desktop_id}: {error}"))
}
