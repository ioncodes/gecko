use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use iced::widget::{Space, button, column, container, opaque, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Length};

use crate::app::Message;
use crate::config::{
    self, BOOT0_FILE, Config, DSP_COEF_FILE, DSP_ROM_FILE, IPL_FILE, NAND_IMAGE_FILE, OTP_FILE, SEEPROM_FILE,
};
use crate::theme::Palette;
use crate::widgets::overlay;

const OTP_SIZE: usize = 0x80;
const SEEPROM_SIZE: usize = 0x100;

/// Raw NAND pages including their spare data, as written by BootMii.
const NAND_IMAGE_SIZE: u64 = 0x2100_0000;

/// BootMii `keys.bin`. BootMii also appends a copy to its NAND backups, which the image may include.
const KEYS_SIZE: usize = 0x400;
const KEYS_MAGIC: &[u8] = b"BackupMii";
const KEYS_OTP_OFFSET: usize = 0x100;
const KEYS_SEEPROM_OFFSET: usize = 0x200;

#[derive(Debug, Clone, Copy)]
pub enum Field {
    Dsp,
    Coef,
    Ipl,
    GameCube,
    Wii,
    Nand,
    Boot0,
    NandImage,
    Keys,
    Otp,
    Seeprom,
}

impl Field {
    fn info(self) -> (&'static str, &'static str) {
        match self {
            Self::Dsp => ("DSP ROM", "Optional"),
            Self::Coef => ("DSP coefficients", "Optional"),
            Self::Ipl => ("GameCube IPL", "Optional"),
            Self::GameCube => ("GameCube games", "Optional"),
            Self::Wii => ("Wii games", "Optional"),
            Self::Nand => ("Wii NAND folder", "Optional"),
            Self::Boot0 => ("boot0.bin", "Required"),
            Self::NandImage => ("nand.bin", "Required"),
            Self::Keys => ("keys.bin", "BootMii OTP and SEEPROM"),
            Self::Otp => ("otp.bin", "Required"),
            Self::Seeprom => ("seeprom.bin", "Optional"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    System,
    Folders,
    Console,
    Finish,
}

impl Step {
    fn all(advanced: bool) -> &'static [Self] {
        if advanced {
            &[Self::System, Self::Folders, Self::Console, Self::Finish]
        } else {
            &[Self::System, Self::Folders, Self::Finish]
        }
    }

    fn index(self, advanced: bool) -> usize {
        Self::all(advanced).iter().position(|&step| step == self).unwrap()
    }

    pub fn next(self, advanced: bool) -> Self {
        let steps = Self::all(advanced);
        steps[(self.index(advanced) + 1).min(steps.len() - 1)]
    }

    pub fn prev(self, advanced: bool) -> Self {
        Self::all(advanced)[self.index(advanced).saturating_sub(1)]
    }

    fn label(self) -> &'static str {
        match self {
            Self::System => "System files",
            Self::Folders => "Game folders",
            Self::Console => "Wii console",
            Self::Finish => "Finish",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Sources {
    dsp: Option<PathBuf>,
    coef: Option<PathBuf>,
    ipl: Option<PathBuf>,
    gcn: Option<PathBuf>,
    wii: Option<PathBuf>,
    nand: Option<PathBuf>,
    boot0: Option<PathBuf>,
    nand_image: Option<PathBuf>,
    keys: Option<PathBuf>,
    otp: Option<PathBuf>,
    seeprom: Option<PathBuf>,
}

impl Sources {
    pub fn path_mut(&mut self, field: Field) -> &mut Option<PathBuf> {
        match field {
            Field::Dsp => &mut self.dsp,
            Field::Coef => &mut self.coef,
            Field::Ipl => &mut self.ipl,
            Field::GameCube => &mut self.gcn,
            Field::Wii => &mut self.wii,
            Field::Nand => &mut self.nand,
            Field::Boot0 => &mut self.boot0,
            Field::NandImage => &mut self.nand_image,
            Field::Keys => &mut self.keys,
            Field::Otp => &mut self.otp,
            Field::Seeprom => &mut self.seeprom,
        }
    }

    fn path(&self, field: Field) -> &Option<PathBuf> {
        match field {
            Field::Dsp => &self.dsp,
            Field::Coef => &self.coef,
            Field::Ipl => &self.ipl,
            Field::GameCube => &self.gcn,
            Field::Wii => &self.wii,
            Field::Nand => &self.nand,
            Field::Boot0 => &self.boot0,
            Field::NandImage => &self.nand_image,
            Field::Keys => &self.keys,
            Field::Otp => &self.otp,
            Field::Seeprom => &self.seeprom,
        }
    }

    fn has_console(&self) -> bool {
        [&self.boot0, &self.nand_image, &self.keys, &self.otp, &self.seeprom]
            .into_iter()
            .any(Option::is_some)
    }

    /// keys.bin and the separate otp.bin and seeprom.bin are alternatives, so choosing one side clears the other.
    pub fn select(&mut self, field: Field, path: PathBuf) {
        match field {
            Field::Keys => {
                self.otp = None;
                self.seeprom = None;
            }
            Field::Otp | Field::Seeprom => self.keys = None,
            _ => {}
        }
        *self.path_mut(field) = Some(path);
    }

    fn clear_console(&mut self) {
        self.boot0 = None;
        self.nand_image = None;
        self.keys = None;
        self.otp = None;
        self.seeprom = None;
    }
}

pub struct Setup {
    pub sources: Sources,
    pub step: Step,
    pub advanced: bool,
    pub busy: bool,
    pub error: Option<String>,
}

impl Setup {
    pub fn new(cfg: &Config, gcn: Option<PathBuf>, wii: Option<PathBuf>) -> Self {
        let system = cfg.system_dir_resolved();
        let starlet = cfg.starlet_dir_resolved();
        let existing =
            |path: &Option<PathBuf>, dir: &Path, name| Config::resolve_in_dir(path, dir, name).filter(|p| p.is_file());

        let sources = Sources {
            dsp: existing(&cfg.dsp_rom, &system, DSP_ROM_FILE),
            coef: existing(&cfg.dsp_coef, &system, DSP_COEF_FILE),
            ipl: existing(&cfg.ipl, &system, IPL_FILE),
            gcn: gcn.or_else(|| cfg.gcn_library.clone()),
            wii: wii.or_else(|| cfg.wii_library.clone()),
            nand: None,
            boot0: existing(&cfg.boot0, &starlet, BOOT0_FILE),
            nand_image: existing(&cfg.nand_image, &starlet, NAND_IMAGE_FILE),
            keys: None,
            otp: existing(&cfg.otp, &starlet, OTP_FILE),
            seeprom: existing(&cfg.seeprom, &starlet, SEEPROM_FILE),
        };

        Self {
            advanced: sources.has_console(),
            sources,
            step: Step::System,
            busy: false,
            error: None,
        }
    }

    pub fn toggle_advanced(&mut self) {
        self.advanced = !self.advanced;
        self.error = None;
        if !self.advanced && self.step == Step::Console {
            self.step = Step::Folders;
        }
    }

    pub fn install_sources(&self) -> Sources {
        let mut sources = self.sources.clone();
        if !self.advanced {
            sources.clear_console();
        }
        sources
    }

    pub fn needed(&self, cfg: &Config, config_exists: bool) -> bool {
        !cfg.setup_completed
            && (!config_exists || (cfg.gcn_library.is_some() && !cfg.ipl_hle && self.sources.ipl.is_none()))
    }

    pub fn view(&self, palette: &Palette, cfg: &Config) -> Element<'static, Message> {
        let heading = text("Set up Gecko").size(24).font(self::semibold()).color(palette.text);

        let mut steps = row![].spacing(16);
        for (index, &step) in Step::all(self.advanced).iter().enumerate() {
            let color = if step == self.step {
                palette.text
            } else {
                palette.text_mute
            };
            let line = if step <= self.step {
                palette.accent
            } else {
                palette.border
            };
            steps = steps.push(
                column![
                    text(format!("{}  {}", index + 1, step.label())).size(12).color(color),
                    self::divider(line),
                ]
                .spacing(10)
                .width(Length::Fill),
            );
        }

        let title = match self.step {
            Step::System => "Add system files",
            Step::Folders => "Add game folders",
            Step::Console => "Add Wii console files",
            Step::Finish => "Review setup",
        };
        let mut content = column![text(title).size(17).font(self::semibold()).color(palette.text)].spacing(12);

        let fields_and_note = match self.step {
            Step::System => Some((
                &[Field::Dsp, Field::Coef, Field::Ipl][..],
                "Leave DSP files empty to use Dolphin's DSP ROM. Leave IPL empty to use IPL HLE for GameCube. Encoded IPLs are decoded automatically.",
            )),
            Step::Folders => Some((
                &[Field::GameCube, Field::Wii, Field::Nand][..],
                "NAND is optional. Choose a root with title/ and shared2/, or leave it empty to use existing storage.",
            )),
            Step::Console => Some((
                &[Field::NandImage, Field::Boot0][..],
                "Starlet LLE and the Wii System Menu run on dumps from your console. nand.bin is a raw NAND image with spare data such as a BootMii backup. Choose BootMii's keys.bin or separate otp.bin and seeprom.bin dumps.",
            )),
            Step::Finish => None,
        };

        if let Some((fields, note)) = fields_and_note {
            let mut rows = column![];
            for (index, &field) in fields.iter().enumerate() {
                if index > 0 {
                    rows = rows.push(self::divider(palette.border));
                }
                rows = rows.push(self.path_row(field, palette));
            }
            content = content.push(rows);
            if self.step == Step::Console {
                content = content.push(self.keys_choice(palette));
            }
            content = content.push(self::note(note, palette));
        } else {
            let names = [
                (self.sources.dsp.is_some(), DSP_ROM_FILE),
                (self.sources.coef.is_some(), DSP_COEF_FILE),
                (self.sources.ipl.is_some(), IPL_FILE),
            ]
            .into_iter()
            .filter_map(|(selected, name)| selected.then_some(name))
            .collect::<Vec<_>>();
            let names = if names.is_empty() {
                "None, using Dolphin's DSP ROM and IPL HLE".to_string()
            } else {
                names.join(" · ")
            };
            content = content
                .push(self::summary_row("System files", &cfg.system_dir_resolved(), palette))
                .push(self::note(names, palette))
                .push(self::divider(palette.border));

            for (label, path) in [("GameCube games", &self.sources.gcn), ("Wii games", &self.sources.wii)] {
                if let Some(path) = path {
                    content = content.push(self::summary_row(label, path, palette));
                }
            }
            if self.sources.nand.is_some() {
                content = content.push(self::summary_row(
                    "Import Wii NAND to",
                    &gecko::paths::fs_root(),
                    palette,
                ));
            }
            let console = self.advanced && self.sources.has_console();
            if console {
                let mut names = vec![BOOT0_FILE, OTP_FILE];
                if self.sources.seeprom.is_some() || self.sources.keys.is_some() {
                    names.push(SEEPROM_FILE);
                }
                names.push(NAND_IMAGE_FILE);
                content = content
                    .push(self::summary_row(
                        "Starlet LLE files",
                        &cfg.starlet_dir_resolved(),
                        palette,
                    ))
                    .push(self::note(names.join(" · "), palette));
            }

            let mut notes = column![].spacing(8);
            if self.sources.gcn.is_none() && self.sources.wii.is_none() {
                notes = notes.push(self::note("Add game folders later from the File menu.", palette));
            }
            if self.sources.nand.is_none() {
                notes = notes.push(self::note(
                    "Wii storage will be kept or created on first boot.",
                    palette,
                ));
            }
            notes = notes.push(self::note("System files with these names will be replaced.", palette));
            if console {
                notes = notes.push(self::note(
                    "Boot the System Menu from File > Boot Wii System Menu. Enable Settings > Boot > Starlet LLE (Wii) to also run Wii games on it.",
                    palette,
                ));
            }
            if self.sources.ipl.is_none() || cfg.ipl_hle {
                notes = notes.push(self::note(
                    "GameCube games will use IPL HLE. Change this in Settings > Boot.",
                    palette,
                ));
            }
            content = content.push(
                container(column![self::divider(palette.border), notes].spacing(16))
                    .padding(iced::Padding::default().top(8)),
            );
        }

        let enabled = !self.busy;
        let mut actions = row![
            self::action("Set up later", Message::SetupClose, palette, ButtonKind::Quiet, enabled),
            self::action(
                if self.advanced {
                    "Hide advanced"
                } else {
                    "Show advanced"
                },
                Message::SetupToggleAdvanced,
                palette,
                ButtonKind::Quiet,
                enabled,
            ),
            Space::new().width(Length::Fill),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if self.step > Step::System {
            actions = actions.push(self::action(
                "Back",
                Message::SetupBack,
                palette,
                ButtonKind::Secondary,
                enabled,
            ));
        }
        let (label, message) = if self.step == Step::Finish {
            ("Finish setup", Message::SetupInstall)
        } else {
            ("Continue", Message::SetupNext)
        };
        actions = actions.push(self::action(label, message, palette, ButtonKind::Primary, enabled));

        let mut body = column![heading, steps, scrollable(content).height(Length::Fill).spacing(10)].spacing(24);
        if let Some(error) = &self.error {
            body = body.push(text(error.clone()).size(12).color(palette.purple));
        }
        if self.busy {
            body = body.push(self::note("Working... Keep Gecko open.", palette));
        }
        let body = body.push(column![self::divider(palette.border), actions].spacing(16));

        opaque(overlay::modal(
            palette,
            600.0,
            24.0,
            Message::Noop,
            container(body).height(466).into(),
        ))
        .into()
    }

    fn keys_choice(&self, palette: &Palette) -> Element<'static, Message> {
        let border = palette.border_2;
        let separator = row![
            self::divider(palette.border),
            text("OR").size(11).font(self::semibold()).color(palette.text_mute),
            self::divider(palette.border),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        container(column![
            self.path_row(Field::Keys, palette),
            separator,
            self.path_row(Field::Otp, palette),
            self::divider(palette.border),
            self.path_row(Field::Seeprom, palette),
        ])
        .padding([0, 14])
        .style(move |_| container::Style {
            border: Border {
                color: border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    fn path_row(&self, field: Field, palette: &Palette) -> Element<'static, Message> {
        let (label, hint) = field.info();
        let path = self.sources.path(field);

        let value: Element<'static, Message> = match path {
            Some(path) => self::path_text(path, palette),
            None => text("No selection").size(12).color(palette.text_mute).into(),
        };
        let info = column![
            row![
                text(label).size(13).font(self::semibold()).color(palette.text),
                text(hint).size(11).color(palette.text_mute)
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            value,
        ]
        .spacing(6)
        .width(Length::Fill);

        let mut controls = row![].spacing(4).align_y(Alignment::Center);
        if path.is_some() {
            controls = controls.push(self::action(
                "Clear",
                Message::SetupClear(field),
                palette,
                ButtonKind::Quiet,
                !self.busy,
            ));
        } else {
            controls = controls.push(Space::new().width(53));
        }
        controls = controls.push(self::action(
            if path.is_some() { "Change..." } else { "Choose..." },
            Message::SetupPick(field),
            palette,
            ButtonKind::Secondary,
            !self.busy,
        ));

        container(row![info, controls].spacing(14).align_y(Alignment::Center))
            .padding([14, 0])
            .into()
    }
}

fn semibold() -> iced::Font {
    iced::Font {
        weight: iced::font::Weight::Semibold,
        ..iced::Font::DEFAULT
    }
}

fn divider(color: Color) -> Element<'static, Message> {
    container(Space::new())
        .height(1)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(color.into()),
            ..Default::default()
        })
        .into()
}

fn note(message: impl text::IntoFragment<'static>, palette: &Palette) -> Element<'static, Message> {
    text(message).size(12).color(palette.text_dim).into()
}

fn path_text(path: &Path, palette: &Palette) -> Element<'static, Message> {
    let full = path.display().to_string();
    let short = match full.char_indices().nth_back(44) {
        Some((start, _)) if full.chars().count() > 46 => format!("...{}", &full[start..]),
        _ => full,
    };

    self::note(short, palette)
}

fn summary_row(label: &'static str, path: &Path, palette: &Palette) -> Element<'static, Message> {
    column![
        text(label).size(13).font(self::semibold()).color(palette.text),
        self::path_text(path, palette)
    ]
    .spacing(5)
    .into()
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Primary,
    Secondary,
    Quiet,
}

fn action(
    label: &'static str,
    message: Message,
    palette: &Palette,
    kind: ButtonKind,
    enabled: bool,
) -> Element<'static, Message> {
    let p = *palette;

    button(text(label).size(12).font(self::semibold()))
        .padding([8, 12])
        .on_press_maybe(enabled.then_some(message))
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let disabled = matches!(status, button::Status::Disabled);
            let (background, foreground, border) = match kind {
                ButtonKind::Primary => (if hovered { p.text_dim } else { p.text }, p.bg, Color::TRANSPARENT),
                ButtonKind::Secondary => (if hovered { p.surface_2 } else { p.surface }, p.text, p.border_2),
                ButtonKind::Quiet => (
                    if hovered { p.surface } else { Color::TRANSPARENT },
                    p.text_dim,
                    Color::TRANSPARENT,
                ),
            };

            button::Style {
                background: Some(Background::Color(if disabled { p.surface } else { background })),
                text_color: if disabled { p.text_mute } else { foreground },
                border: Border {
                    color: border,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

pub async fn pick(field: Field) -> Option<PathBuf> {
    let dialog = rfd::AsyncFileDialog::new().set_title(field.info().0);

    let handle = match field {
        Field::GameCube | Field::Wii | Field::Nand => dialog.pick_folder().await,
        _ => dialog.pick_file().await,
    };
    handle.map(|h| h.path().to_path_buf())
}

fn read_rom(path: &Path, size: usize) -> anyhow::Result<Vec<u8>> {
    let metadata = fs::metadata(path).with_context(|| format!("Cannot read {}", path.display()))?;
    ensure!(
        metadata.is_file() && metadata.len() == size as u64,
        "{} must be a {}-byte ROM file",
        path.display(),
        size
    );

    let data = fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    ensure!(
        data.len() == size,
        "{} changed while being read; select it again",
        path.display()
    );
    Ok(data)
}

fn system_files(sources: &Sources) -> anyhow::Result<Vec<(&'static str, Vec<u8>)>> {
    let mut files = Vec::new();
    if let Some(path) = &sources.dsp {
        files.push((DSP_ROM_FILE, self::read_rom(path, 8192)?));
    }
    if let Some(path) = &sources.coef {
        files.push((DSP_COEF_FILE, self::read_rom(path, 4096)?));
    }

    if let Some(path) = &sources.ipl {
        let mut data = self::read_rom(path, image::ipl::IPL_ROM_SIZE)?;
        if image::ipl::is_encoded(&data) {
            image::ipl::scramble(&mut data);
        }
        ensure!(
            !image::ipl::is_encoded(&data),
            "{} is not a recognized encoded or decoded GameCube IPL",
            path.display()
        );
        files.push((IPL_FILE, data));
    }

    Ok(files)
}

struct Keys {
    otp: Vec<u8>,
    seeprom: Vec<u8>,
}

impl Keys {
    fn parse(data: &[u8]) -> Option<Self> {
        (data.len() == KEYS_SIZE && data.starts_with(KEYS_MAGIC)).then(|| Self {
            otp: data[KEYS_OTP_OFFSET..][..OTP_SIZE].to_vec(),
            seeprom: data[KEYS_SEEPROM_OFFSET..][..SEEPROM_SIZE].to_vec(),
        })
    }
}

fn read_keys(path: &Path) -> anyhow::Result<Keys> {
    let invalid = || format!("{} is not a BootMii keys.bin", path.display());
    let len = fs::metadata(path)
        .with_context(|| format!("Cannot read {}", path.display()))?
        .len();
    ensure!(len == KEYS_SIZE as u64, invalid());

    let data = fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    Keys::parse(&data).with_context(invalid)
}

fn validate_nand_image(path: &Path) -> anyhow::Result<()> {
    let len = fs::metadata(path)
        .with_context(|| format!("Cannot read {}", path.display()))?
        .len();
    ensure!(
        len == NAND_IMAGE_SIZE || len == NAND_IMAGE_SIZE + KEYS_SIZE as u64,
        "{} is not a raw Wii NAND image with spare data such as a BootMii nand.bin",
        path.display()
    );
    Ok(())
}

fn console_files(sources: &Sources) -> anyhow::Result<Vec<(&'static str, Vec<u8>)>> {
    if !sources.has_console() {
        return Ok(Vec::new());
    }

    let boot0 = sources
        .boot0
        .as_deref()
        .context("Choose boot0.bin or clear the Wii console files.")?;
    let nand = sources
        .nand_image
        .as_deref()
        .context("Choose nand.bin or clear the Wii console files.")?;
    self::validate_nand_image(nand)?;
    let keys = sources.keys.as_deref().map(self::read_keys).transpose()?;

    let otp = match &sources.otp {
        Some(path) => self::read_rom(path, OTP_SIZE)?,
        None => keys
            .as_ref()
            .map(|keys| keys.otp.clone())
            .context("Choose keys.bin or otp.bin.")?,
    };
    let seeprom = match &sources.seeprom {
        Some(path) => Some(self::read_rom(path, SEEPROM_SIZE)?),
        None => keys.map(|keys| keys.seeprom),
    };

    let boot0 = fs::read(boot0).with_context(|| format!("Cannot read {}", boot0.display()))?;
    let mut files = vec![(BOOT0_FILE, boot0), (OTP_FILE, otp)];
    if let Some(seeprom) = seeprom {
        files.push((SEEPROM_FILE, seeprom));
    }
    Ok(files)
}

pub fn validate_step(sources: &Sources, step: Step) -> anyhow::Result<()> {
    match step {
        Step::System => self::system_files(sources).map(drop),
        Step::Folders => self::validate_folders(sources),
        Step::Console => self::console_files(sources).map(drop),
        Step::Finish => Ok(()),
    }
}

fn validate_folders(sources: &Sources) -> anyhow::Result<()> {
    for path in [&sources.gcn, &sources.wii].into_iter().flatten() {
        ensure!(path.is_dir(), "Game folder does not exist: {}", path.display());
    }

    Ok(())
}

fn stage_nand(source: &Path, destination: &Path) -> anyhow::Result<Option<tempfile::TempDir>> {
    let source = fs::canonicalize(source).context("Cannot open the selected NAND folder")?;
    if destination.exists() && fs::canonicalize(destination)? == source {
        return Ok(None);
    }

    ensure!(
        !destination.exists(),
        "Wii storage already exists at {}. Leave NAND unselected to keep it. Importing requires an unused destination.",
        destination.display()
    );
    ensure!(
        source.join("title").is_dir() && source.join("shared2").is_dir(),
        "Choose a NAND root containing title/ and shared2/."
    );

    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    ensure!(
        !fs::canonicalize(parent)?.starts_with(&source),
        "The NAND destination cannot be inside the source folder."
    );

    let stage = tempfile::tempdir_in(parent)?;
    let root = stage.path().join("nand");
    fs::create_dir(&root)?;

    for entry in walkdir::WalkDir::new(&source).follow_links(false) {
        let entry = entry.context("Cannot read a NAND entry")?;
        let target = root.join(entry.path().strip_prefix(&source)?);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else if entry.file_type().is_file() {
            fs::copy(entry.path(), &target).with_context(|| format!("Cannot copy {}", entry.path().display()))?;
        } else {
            bail!(
                "NAND contains a symbolic link or special file: {}",
                entry.path().display()
            );
        }
    }

    Ok(Some(stage))
}

fn stage_nand_image(source: &Path, destination: &Path) -> anyhow::Result<Option<tempfile::NamedTempFile>> {
    if destination.exists() && fs::canonicalize(destination)? == fs::canonicalize(source)? {
        return Ok(None);
    }

    ensure!(
        !destination.exists(),
        "A Wii NAND image already exists at {}. Keep it selected to reuse it or move it away to import another one.",
        destination.display()
    );

    let mut source_file = fs::File::open(source).with_context(|| format!("Cannot read {}", source.display()))?;
    let mut stage = tempfile::NamedTempFile::new_in(destination.parent().unwrap())?;
    std::io::copy(&mut source_file, stage.as_file_mut())
        .with_context(|| format!("Cannot copy {}", source.display()))?;
    stage.as_file().sync_all()?;
    Ok(Some(stage))
}

fn stage_files(
    dir: &Path,
    files: Vec<(&'static str, Vec<u8>)>,
) -> anyhow::Result<Vec<(PathBuf, tempfile::NamedTempFile)>> {
    let mut staged = Vec::new();
    for (name, data) in files {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        staged.push((dir.join(name), file));
    }
    Ok(staged)
}

pub fn install(sources: Sources, mut cfg: Config, config_path: &Path, nand_dest: &Path) -> anyhow::Result<Config> {
    let files = self::system_files(&sources)?;
    self::validate_folders(&sources)?;
    let console = self::console_files(&sources)?;
    let console_seeprom = console.iter().any(|&(name, _)| name == SEEPROM_FILE);

    let nand_stage = sources
        .nand
        .as_deref()
        .map(|p| self::stage_nand(p, nand_dest))
        .transpose()?
        .flatten();

    let system = cfg.system_dir_resolved();
    fs::create_dir_all(&system).with_context(|| format!("Cannot create {}", system.display()))?;
    let mut staged = self::stage_files(&system, files)?;

    let starlet = cfg.starlet_dir_resolved();
    let nand_image_dest = starlet.join(NAND_IMAGE_FILE);
    let mut nand_image_stage = None;
    if !console.is_empty() {
        fs::create_dir_all(&starlet).with_context(|| format!("Cannot create {}", starlet.display()))?;
        staged.extend(self::stage_files(&starlet, console)?);
        nand_image_stage = self::stage_nand_image(sources.nand_image.as_deref().unwrap(), &nand_image_dest)?;
    }

    for (path, file) in staged {
        file.persist(&path)
            .with_context(|| format!("Cannot install {}", path.display()))?;
    }

    if let Some(stage) = nand_stage {
        ensure!(
            !nand_dest.exists(),
            "Wii storage was created during setup; it has not been replaced."
        );
        fs::rename(stage.path().join("nand"), nand_dest).context("Cannot install Wii NAND")?;
    }

    if let Some(stage) = nand_image_stage {
        stage
            .persist_noclobber(&nand_image_dest)
            .context("Cannot install Wii NAND image")?;
    }

    if sources.dsp.is_some() {
        cfg.dsp_rom = Some(system.join(DSP_ROM_FILE));
    }
    if sources.coef.is_some() {
        cfg.dsp_coef = Some(system.join(DSP_COEF_FILE));
    }
    if sources.ipl.is_some() {
        cfg.ipl = Some(system.join(IPL_FILE));
    } else {
        cfg.ipl_hle = true;
    }
    if sources.nand_image.is_some() {
        cfg.boot0 = Some(starlet.join(BOOT0_FILE));
        cfg.otp = Some(starlet.join(OTP_FILE));
        cfg.seeprom = console_seeprom.then(|| starlet.join(SEEPROM_FILE));
        cfg.nand_image = Some(nand_image_dest);
    }
    cfg.gcn_library = sources.gcn;
    cfg.wii_library = sources.wii;
    cfg.setup_completed = true;

    config::save(config_path, &cfg).context("Files were installed, but settings could not be saved. Check permissions on config.toml. If retrying, leave NAND unselected.")?;
    Ok(cfg)
}

pub async fn run_install(sources: Sources, cfg: Config) -> Result<Config, String> {
    let path = config::config_path();
    let nand = gecko::paths::fs_root();

    tokio::task::spawn_blocking(move || self::install(sources, cfg, &path, &nand).map_err(|e| format!("{e:#}")))
        .await
        .map_err(|e| e.to_string())?
}
