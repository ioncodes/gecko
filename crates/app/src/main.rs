mod app;
mod banner;
mod cache;
mod config;
mod game;
mod keybinds;
mod library;
mod library_disc;
mod player;
mod setup;
mod theme;
mod update;
mod widgets;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::path::PathBuf;

use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug, Clone)]
#[command(version, about = "Gecko: A humble GameCube/Wii emulator")]
struct Args {
    #[arg(
        long,
        default_value_t = false,
        help = "Use Starlet LLE instead of HLE (not implemented yet)"
    )]
    starlet_lle: bool,

    #[arg(long)]
    gcn: Option<PathBuf>,
    #[arg(long)]
    wii: Option<PathBuf>,
}

fn main() -> iced::Result {
    if tracing::level_filters::STATIC_MAX_LEVEL != tracing::level_filters::LevelFilter::OFF {
        tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")))
            .init();
    }

    let args = Args::parse();

    iced::daemon(
        move || app::App::boot(args.gcn.clone(), args.wii.clone(), args.starlet_lle),
        app::App::update,
        app::App::view,
    )
    .title(app::App::title)
    .theme(app::App::theme)
    .subscription(app::App::subscription)
    .run()
}
