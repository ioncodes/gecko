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
        requires = "console_files",
        help = "Use Starlet LLE instead of HLE"
    )]
    starlet_lle: bool,

    #[command(flatten)]
    console: Option<gecko::ConsoleFiles>,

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
    let starlet_lle = args.console.clone().filter(|_| args.starlet_lle);

    iced::daemon(
        move || app::App::boot(args.gcn.clone(), args.wii.clone(), starlet_lle.clone()),
        app::App::update,
        app::App::view,
    )
    .title(app::App::title)
    .theme(app::App::theme)
    .subscription(app::App::subscription)
    .run()
}
