//! MTGA Draft Tool, egui front end. See `rust/README.md`.

mod appdata;
mod catalog;
mod cli;
mod draft;
mod images;
mod live;
mod resolver;
mod session;
mod sync;
mod theme;
mod tiers;
mod ui;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui;
use mtga_core::configuration::{Configuration, read_configuration, write_configuration};
use mtga_core::constants::APPLICATION_VERSION;
use mtga_core::file_extractor::{
    Environment, retrieve_arena_directory, search_arena_log_locations,
};
use mtga_core::paths::Paths;
use mtga_core::utils::purge_raw_cache;

fn main() -> eframe::Result {
    let args = cli::Args::parse(std::env::args().skip(1))
        .unwrap_or_else(|err| exit_with(&format!("{err}\n\n{}", cli::USAGE)));
    if args.help {
        println!("{}", cli::USAGE);
        return Ok(());
    }
    if args.version {
        println!("MTGA Draft Tool v{APPLICATION_VERSION} (Rust)");
        return Ok(());
    }

    let data_dir = appdata::data_dir_from_env(args.data_dir.as_deref());
    let imported =
        appdata::prepare(&data_dir, &appdata::python_dir()).unwrap_or_else(|err| exit_with(&err));
    let paths = Paths::new(&data_dir, &data_dir);
    if let Err(err) = mtga_core::logger::init(&paths) {
        eprintln!("mtga-draft-tool: no debug log: {err}");
    }
    appdata::remove_old_draft_logs(&paths.draft_log_folder(), SystemTime::now());

    let config_file = data_dir.join("config.json");
    let (mut settings, readable) = read_configuration(&config_file);
    let mut notice = imported.then(|| {
        format!(
            "Copied your settings, datasets and drafts from the Python app to {}.",
            data_dir.display()
        )
    });
    if !readable && config_file.exists() {
        // Keep the unreadable file; the next save would replace it.
        let backup = data_dir.join("config.json.bad");
        if std::fs::rename(&config_file, &backup).is_ok() {
            notice = Some(format!(
                "The settings file was unreadable. Using defaults; the old file is {}.",
                backup.display()
            ));
        }
    }

    let log = find_arena(&args, &mut settings);
    let online = !args.offline;
    let demo = args.demo.map(|dataset| ui::DemoOptions {
        dataset,
        pool: args.pool.unwrap_or(cli::DEFAULT_POOL),
        seed: args.seed.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos() as u64)
        }),
    });
    let upgraded = settings.settings.last_run_version != APPLICATION_VERSION;
    let sync = online && demo.is_none() && (upgraded || settings.settings.auto_sync_datasets);
    if upgraded && sync {
        // The cache is keyed by request, and requests can change with versions.
        purge_raw_cache(&paths);
        settings.settings.last_run_version = APPLICATION_VERSION.to_owned();
    }
    write_configuration(&settings, &config_file);

    let live = demo.is_none().then(|| live::Config {
        rediscover: args.file.is_none() && !settings.settings.arena_log_pinned,
        log,
        paths: paths.clone(),
        known_sets: catalog::scan_dir(&paths.sets_folder())
            .into_iter()
            .map(|file| file.set)
            .collect(),
        online,
        draft_log: settings.settings.draft_log_enabled,
    });
    let viewport = viewport(args.overlay, &settings);
    let config = ui::Config {
        paths,
        settings,
        config_file,
        demo,
        live,
        online,
        sync,
        overlay: args.overlay,
        notice,
    };
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "MTGA Draft Tool",
        options,
        Box::new(|cc| Ok(Box::new(ui::MtgaApp::new(cc, config)))),
    )
}

fn exit_with(message: &str) -> ! {
    eprintln!("mtga-draft-tool: {message}");
    std::process::exit(2);
}

/// Locate Arena's log and data folder. What was found goes into the settings,
/// except a log path the user pinned or gave for this run only.
fn find_arena(args: &cli::Args, config: &mut Configuration) -> PathBuf {
    let settings = &mut config.settings;
    let environment = Environment::current();
    let log = match &args.file {
        Some(file) => file.clone(),
        None => {
            let found = search_arena_log_locations(
                &environment,
                None,
                Some(&settings.arena_log_location),
                settings.arena_log_pinned,
            );
            if !found.is_empty() && !settings.arena_log_pinned {
                settings.arena_log_location.clone_from(&found);
            }
            if found.is_empty() {
                settings.arena_log_location.clone().into()
            } else {
                found.into()
            }
        }
    };
    let has_cards = |folder: &str| {
        !folder.is_empty() && Path::new(folder).join("Downloads").join("Raw").is_dir()
    };
    if let Some(data) = &args.data {
        settings.database_location = data.to_string_lossy().into_owned();
    } else if !has_cards(&settings.database_location) && log.is_file() {
        let found = retrieve_arena_directory(&environment, &log);
        if !found.is_empty() {
            settings.database_location = found;
        }
    }
    log
}

/// `1200x800` from Tk's `1200x800+50+50`.
fn parse_size(geometry: &str) -> Option<[f32; 2]> {
    let size = geometry.split('+').next()?;
    let (width, height) = size.split_once('x')?;
    let size = [width.parse().ok()?, height.parse().ok()?];
    size.iter()
        .all(|side: &f32| (200.0..=10_000.0).contains(side))
        .then_some(size)
}

fn viewport(overlay: bool, config: &Configuration) -> egui::ViewportBuilder {
    if overlay {
        return egui::ViewportBuilder::default()
            .with_title("MTGA Draft Overlay")
            .with_app_id("mtga-draft-tool-overlay")
            .with_inner_size([380.0, 560.0])
            .with_min_inner_size([300.0, 260.0]);
    }
    let size = parse_size(&config.settings.main_window_geometry)
        .filter(|size| size[0] >= 760.0)
        .unwrap_or([1280.0, 800.0]);
    egui::ViewportBuilder::default()
        .with_title(format!("MTGA Draft Tool v{APPLICATION_VERSION}"))
        .with_app_id("mtga-draft-tool")
        .with_inner_size(size)
        .with_min_inner_size([360.0, 320.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_sizes() {
        assert_eq!(parse_size("1200x800+50+50"), Some([1200.0, 800.0]));
        assert_eq!(parse_size("900x700"), Some([900.0, 700.0]));
        assert_eq!(parse_size("1x1+0+0"), None);
        assert_eq!(parse_size("junk"), None);
    }

    #[test]
    fn explicit_paths_are_used_but_not_saved_as_the_log() {
        let root = tempfile::tempdir().unwrap();
        let args = cli::Args {
            file: Some(root.path().join("Player.log")),
            data: Some(root.path().to_path_buf()),
            ..cli::Args::default()
        };
        let mut config = Configuration::default();
        assert_eq!(
            find_arena(&args, &mut config),
            root.path().join("Player.log")
        );
        assert!(config.settings.arena_log_location.is_empty());
        assert_eq!(
            config.settings.database_location,
            root.path().to_string_lossy()
        );
    }
}
