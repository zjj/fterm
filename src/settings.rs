#[path = "../vendor/warp/app/src/themes/ansi_palettes.rs"]
mod ansi;

use crate::{
    Action, Workspace, about, shortcuts,
    sidebar::{
        ButtonStyle, CopyableText, Menu, action_button, control_button, input_frame,
        validation_message,
    },
    updates,
};
use alacritty_terminal::tty;
use anyhow::{Context, Result, ensure};
#[cfg(target_os = "macos")]
use core_text::{
    font_collection,
    font_descriptor::{SymbolicTraitAccessors, TraitAccessors},
};
use crossfont::{FontDesc, GlyphKey, Rasterize, Rasterizer, Size, Slant, Style, Weight};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use warpui::{
    AppContext, Entity, SingletonEntity, ViewContext, assets::asset_cache::AssetSource,
    color::ColorU, elements::*, text_layout::ClipConfig,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    #[default]
    Classic,
    Dark,
    Light,
    Dracula,
    SolarizedDark,
    SolarizedLight,
    GruvboxDark,
    GruvboxLight,
}

const THEMES: [Theme; 8] = [
    Theme::Classic,
    Theme::Dark,
    Theme::Light,
    Theme::Dracula,
    Theme::SolarizedDark,
    Theme::SolarizedLight,
    Theme::GruvboxDark,
    Theme::GruvboxLight,
];
const CLASSIC: [[u32; 8]; 2] = [
    [
        0x1d2021ff, 0xe66b70ff, 0x8ecf7aff, 0xeac478ff, 0x72a8e6ff, 0xc895deff, 0x66caccff,
        0xd0d9dcff,
    ],
    [
        0x707880ff, 0xff8085ff, 0xa6e88eff, 0xffdb96ff, 0x93c5ffff, 0xdfb1f2ff, 0x86edf0ff,
        0xffffffff,
    ],
];

#[derive(Clone, Copy)]
pub struct Colors {
    pub name: &'static str,
    pub bg: ColorU,
    pub fg: ColorU,
    pub muted: ColorU,
    pub accent: ColorU,
    pub(super) focus_ring: ColorU,
    pub(super) error_text: ColorU,
    pub selection: ColorU,
    pub ansi: &'static [[u32; 8]; 2],
}

fn mix(a: ColorU, b: ColorU, ratio: u16) -> ColorU {
    let channel =
        |x: u8, y: u8| ((u16::from(x) * (100 - ratio) + u16::from(y) * ratio) / 100) as u8;
    ColorU::new(channel(a.r, b.r), channel(a.g, b.g), channel(a.b, b.b), 255)
}

fn luminance(color: ColorU) -> f64 {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn contrast(a: ColorU, b: ColorU) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn contrasting_ink(background: ColorU) -> ColorU {
    let (black, white) = (ColorU::from_u32(0x000000ff), ColorU::from_u32(0xffffffff));
    if contrast(background, black) >= contrast(background, white) {
        black
    } else {
        white
    }
}

pub(super) fn primary_colors(accent: ColorU, emphasis: u16) -> (ColorU, ColorU) {
    let ink = contrasting_ink(accent);
    let fill = mix(accent, contrasting_ink(ink), emphasis);
    (fill, ink)
}

impl Theme {
    pub fn colors(self) -> Colors {
        let (name, bg, fg, accent, ansi) = match self {
            Self::Classic => ("fterm", 0x25292cff, 0xd0d9dcff, 0x62a8d7ff, &CLASSIC),
            Self::Dark => (
                "Warp Dark",
                0x050505ff,
                0xffffffff,
                0x19aad8ff,
                &ansi::DARK_MODE,
            ),
            Self::Light => (
                "Warp Light",
                0xffffffff,
                0x111111ff,
                0x00c2ffff,
                &ansi::LIGHT_MODE,
            ),
            Self::Dracula => (
                "Dracula",
                0x282a36ff,
                0xf8f8f2ff,
                0xff79c6ff,
                &ansi::DRACULA,
            ),
            Self::SolarizedDark => (
                "Solarized Dark",
                0x002b36ff,
                0xf8f8f2ff,
                0xcb4b16ff,
                &ansi::SOLARIZED_DARK,
            ),
            Self::SolarizedLight => (
                "Solarized Light",
                0xfdf6e3ff,
                0x586e75ff,
                0x66b5a9ff,
                &ansi::SOLARIZED_LIGHT,
            ),
            Self::GruvboxDark => (
                "Gruvbox Dark",
                0x282828ff,
                0xebdbb2ff,
                0xfc802dff,
                &ansi::GRUVBOX_DARK,
            ),
            Self::GruvboxLight => (
                "Gruvbox Light",
                0xfbf1c7ff,
                0x3c3836ff,
                0xad3b14ff,
                &ansi::GRUVBOX_LIGHT,
            ),
        };
        let (bg, fg, accent) = (
            ColorU::from_u32(bg),
            ColorU::from_u32(fg),
            ColorU::from_u32(accent),
        );
        let mut colors = Colors {
            name,
            bg,
            fg,
            accent,
            ansi,
            muted: mix(bg, fg, 72),
            focus_ring: accent,
            error_text: ColorU::from_u32(ansi[0][1]),
            selection: mix(bg, accent, 36),
        };
        let surfaces = [
            bg,
            colors.surface(),
            colors.active_surface(),
            colors.selected_surface(10),
        ];
        let ink = contrasting_ink(colors.surface());
        let readable = |color, minimum| {
            (0..100)
                .step_by(5)
                .map(|amount| mix(color, ink, amount))
                .find(|color| surfaces.iter().all(|bg| contrast(*color, *bg) >= minimum))
                .unwrap_or(ink)
        };
        colors.muted = readable(colors.muted, 4.5);
        colors.focus_ring = readable(colors.focus_ring, 3.);
        colors.error_text = readable(colors.error_text, 4.5);
        colors
    }
}

impl Colors {
    pub fn overlay(self, alpha: u8) -> ColorU {
        ColorU {
            a: alpha,
            ..self.fg
        }
    }
    pub fn surface(self) -> ColorU {
        mix(self.bg, self.fg, 6)
    }
    pub(super) fn active_surface(self) -> ColorU {
        self.selected_surface(0)
    }
    pub(super) fn selected_surface(self, emphasis: u16) -> ColorU {
        mix(self.surface(), self.accent, 16 + emphasis)
    }
    pub(super) fn destructive(self) -> ColorU {
        ColorU::from_u32(self.ansi[0][1])
    }
}

const DEFAULT_SIZE: [u16; 2] = [1040, 660];

#[cfg(target_os = "macos")]
const MONO_FONT: &str = "Menlo";

#[cfg(target_os = "macos")]
pub(super) fn default_fonts() -> Result<(&'static str, &'static str)> {
    Ok(("Helvetica Neue", MONO_FONT))
}

#[cfg(target_os = "linux")]
pub(super) fn default_fonts() -> Result<(&'static str, &'static str)> {
    use fontconfig::{FC_FAMILY, FC_LANG, FontFormat, Pattern, sort_fonts};
    use std::{ffi::CStr, sync::OnceLock};

    static FONTS: OnceLock<Result<(String, String), String>> = OnceLock::new();
    fn discover() -> Result<(String, String)> {
        let fc = system_fontconfig()?;
        let find = |generic: &CStr, require_mono: bool| -> Result<String> {
            let mut pattern = Pattern::new(&fc);
            pattern.add_string(FC_FAMILY, generic);
            pattern.add_string(FC_LANG, c"en");
            let usable_family = |font: &Pattern<'_>| {
                if matches!(font.format(), Ok(FontFormat::TrueType | FontFormat::CFF))
                    && font
                        .lang_set()
                        .is_some_and(|langs| langs.into_iter().any(|lang| lang == "en"))
                    && (!require_mono || is_monospace(font))
                {
                    font.get_string(FC_FAMILY).map(str::to_owned)
                } else {
                    None
                }
            };
            let matched_family = usable_family(&pattern.font_match());
            matched_family
                .or_else(|| {
                    sort_fonts(&pattern, false)
                        .iter()
                        .find_map(|font| usable_family(&font))
                })
                .with_context(|| {
                    format!("No usable system {} font found", generic.to_string_lossy())
                })
        };
        Ok((find(c"sans-serif", false)?, find(c"monospace", true)?))
    }
    FONTS
        .get_or_init(|| discover().map_err(|err| format!("{err:#}")))
        .as_ref()
        .map(|(ui, mono)| (ui.as_str(), mono.as_str()))
        .map_err(|err| anyhow::anyhow!("{err}"))
}

pub fn path() -> PathBuf {
    let home = || std::env::home_dir().expect("Cannot locate the home directory");
    #[cfg(target_os = "macos")]
    return home().join(".config/fterm/settings.json");
    #[cfg(target_os = "linux")]
    return std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
        .join("fterm/settings.json");
}

#[cfg(target_os = "macos")]
fn monospace_names() -> Result<Vec<String>> {
    let names = font_collection::create_for_all_families()
        .get_descriptors()
        .context("Cannot list installed monospace fonts")?;
    let mut families: Vec<_> = names
        .iter()
        .filter(|face| face.traits().symbolic_traits().is_monospace())
        .map(|face| face.family_name())
        .filter(|name| !name.starts_with('.'))
        .collect();
    families.sort_by(|a, b| {
        let rank = |s: &str| match s {
            "Menlo" => 0,
            "Monaco" => 1,
            _ => 2,
        };
        rank(a).cmp(&rank(b)).then(a.cmp(b))
    });
    families.dedup();
    Ok(families)
}

#[cfg(target_os = "linux")]
fn system_fontconfig() -> Result<fontconfig::Fontconfig> {
    use fontconfig_sys::{FcConfigGetCurrent, FcConfigGetFonts, FcSetSystem};
    let fc = fontconfig::Fontconfig::new().context("Cannot initialize Fontconfig")?;
    // The current Fontconfig owns the set. The 0.8 iterator cannot handle an empty set.
    let has_fonts = unsafe {
        let config = FcConfigGetCurrent();
        !config.is_null()
            && FcConfigGetFonts(config, FcSetSystem)
                .as_ref()
                .is_some_and(|fonts| fonts.nfont > 0)
    };
    ensure!(
        has_fonts,
        "No system fonts found. Install a sans-serif and a monospace font."
    );
    Ok(fc)
}

#[cfg(target_os = "linux")]
fn is_monospace(font: &fontconfig::Pattern<'_>) -> bool {
    use fontconfig::{FC_CHARCELL, FC_MONO, FC_SPACING};
    matches!(font.get_int(FC_SPACING), Some(FC_MONO | FC_CHARCELL))
}

#[cfg(target_os = "linux")]
fn monospace_names() -> Result<Vec<String>> {
    use fontconfig::{FC_FAMILY, FC_SPACING, ObjectSet, Pattern, list_fonts};

    let fc = system_fontconfig()?;
    let pattern = Pattern::new(&fc);
    let mut objects = ObjectSet::new(&fc);
    objects.add(FC_FAMILY);
    objects.add(FC_SPACING);
    let mut families: Vec<_> = list_fonts(&pattern, Some(&objects))
        .iter()
        .filter(is_monospace)
        .filter_map(|font| font.get_string(FC_FAMILY).map(str::to_owned))
        .collect();
    families.sort_unstable();
    families.dedup();
    Ok(families)
}

fn font_families() -> Result<Vec<(String, MouseStateHandle)>> {
    let families = monospace_names()?;
    ensure!(!families.is_empty(), "No monospace fonts found");
    Ok(families
        .into_iter()
        .map(|name| (name, Default::default()))
        .collect())
}

fn validate_size([width, height]: [u16; 2]) -> Result<()> {
    ensure!(
        (640..=8192).contains(&width) && (400..=8192).contains(&height),
        "Width: 640–8192 pt, height: 400–8192 pt"
    );
    Ok(())
}

const MAX_LINE_SPACING: i8 = 12;
const MIN_LINE_ADJUSTMENT: i8 = -4;
const MAX_CHARACTER_SPACING: u8 = 4;
pub(super) const DEFAULT_FONT_SIZE: u8 = 13;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum LineSpacing {
    Auto { adjustment: i8 },
    Fixed(u8),
}

impl LineSpacing {
    const AUTO: Self = Self::Auto { adjustment: 0 };

    fn padding(self, base: f64) -> f64 {
        match self {
            Self::Auto { adjustment } => ((base * 0.1).floor() + f64::from(adjustment)).max(0.),
            Self::Fixed(points) => f64::from(points),
        }
    }

    fn step(self, delta: i8) -> Self {
        match self {
            Self::Auto { adjustment } => Self::Auto {
                adjustment: (adjustment + delta).clamp(MIN_LINE_ADJUSTMENT, MAX_LINE_SPACING),
            },
            Self::Fixed(points) => Self::Fixed(
                points
                    .saturating_add_signed(delta)
                    .min(MAX_LINE_SPACING as u8),
            ),
        }
    }

    fn label(self) -> String {
        match self {
            Self::AUTO => "Auto".into(),
            Self::Auto { adjustment } => format!("Auto {adjustment:+} pt"),
            Self::Fixed(points) => format!("Fixed +{points} pt"),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarSize {
    Small,
    #[default]
    Default,
    Large,
}

impl SidebarSize {
    pub(super) fn factor(self) -> f32 {
        match self {
            Self::Small => 0.875,
            Self::Default => 1.,
            Self::Large => 1.125,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionPersistence {
    #[default]
    Auto,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub font_family: String,
    pub font_size: u8,
    pub line_spacing: LineSpacing,
    pub character_spacing: u8,
    #[serde(skip)]
    pub cell: [u16; 2],
    pub window_size: [u16; 2],
    pub theme: Theme,
    pub sidebar_size: SidebarSize,
    pub(super) hint_shortcut: crate::hints::Shortcut,
    pub shell: Option<String>,
    pub login_shell: bool,
    pub session_persistence: SessionPersistence,
    pub command_decorations: bool,
    pub notify_on_bell: bool,
    pub auto_check_updates: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            font_family: MONO_FONT.into(),
            #[cfg(target_os = "linux")]
            font_family: String::new(),
            font_size: DEFAULT_FONT_SIZE,
            line_spacing: LineSpacing::AUTO,
            character_spacing: 0,
            cell: [8, 19],
            window_size: DEFAULT_SIZE,
            theme: Theme::Classic,
            sidebar_size: SidebarSize::Default,
            hint_shortcut: Default::default(),
            shell: None,
            login_shell: true,
            session_persistence: SessionPersistence::Auto,
            command_decorations: false,
            notify_on_bell: false,
            auto_check_updates: false,
        }
    }
}

fn validate_shell(program: &str) -> Result<()> {
    let path = Path::new(program);
    ensure!(path.is_absolute(), "Shell must be an absolute path");
    let meta = fs::metadata(path).with_context(|| format!("Cannot open shell {program}"))?;
    ensure!(meta.is_file(), "Not a file: {program}");
    let executable = std::ffi::CString::new(program)?;
    // The path is NUL-terminated and stays alive for the access check.
    ensure!(
        unsafe { libc::access(executable.as_ptr(), libc::X_OK) } == 0,
        "Not executable: {program}"
    );
    Ok(())
}

impl Preferences {
    fn validate_font_dimensions(&self) -> Result<()> {
        ensure!(
            (9..=32).contains(&self.font_size),
            "Font size must be 9–32 pt"
        );
        ensure!(
            match self.line_spacing {
                LineSpacing::Auto { adjustment } =>
                    (MIN_LINE_ADJUSTMENT..=MAX_LINE_SPACING).contains(&adjustment),
                LineSpacing::Fixed(points) => points <= MAX_LINE_SPACING as u8,
            },
            "Line spacing adjustment must be {MIN_LINE_ADJUSTMENT} to {MAX_LINE_SPACING} pt (0 to {MAX_LINE_SPACING} pt for fixed spacing)"
        );
        ensure!(
            self.character_spacing <= MAX_CHARACTER_SPACING,
            "Character spacing must be 0 to {MAX_CHARACTER_SPACING} pt"
        );
        Ok(())
    }

    pub(super) fn measure_font(&mut self) -> Result<()> {
        self.validate_font_dimensions()?;
        #[cfg(target_os = "macos")]
        {
            let faces = font_collection::create_for_family(&self.font_family)
                .and_then(|family| family.get_descriptors())
                .context("Font not installed")?;
            ensure!(
                faces
                    .iter()
                    .any(|face| face.traits().symbolic_traits().is_monospace()),
                "Expected a monospace font"
            );
        }
        #[cfg(target_os = "linux")]
        ensure!(
            monospace_names()?.contains(&self.font_family),
            "Expected an installed monospace font"
        );
        let size = Size::new(self.font_size.into());
        let desc = FontDesc::new(
            self.font_family.clone(),
            Style::Description {
                slant: Slant::Normal,
                weight: Weight::Normal,
            },
        );
        let mut rasterizer = Rasterizer::new()?;
        let key = rasterizer.load_font(&desc, size)?;
        // FreeType initializes size-dependent metrics when it loads the first glyph.
        rasterizer.get_glyph(GlyphKey {
            character: 'm',
            font_key: key,
            size,
        })?;
        let metrics = rasterizer.metrics(key, size)?;
        let base = metrics
            .line_height
            .max(f64::from(self.font_size) * 1.35)
            .ceil();
        self.cell = [
            (metrics.average_advance.ceil().max(1.) + f64::from(self.character_spacing)) as u16,
            (base + self.line_spacing.padding(base)) as u16,
        ];
        Ok(())
    }
    pub fn apply_shell(&self, options: &mut tty::Options) -> Result<()> {
        if options.shell.is_none()
            && let Some(path) = &self.shell
        {
            validate_shell(path)?;
            let args = if self.login_shell {
                vec!["-l".into()]
            } else {
                vec![]
            };
            options.shell = Some(tty::Shell::new(path.clone(), args));
            options.env.insert("SHELL".into(), path.clone());
        }
        Ok(())
    }
    fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => {
                let prefs: Self = serde_json::from_slice(&bytes)?;
                validate_size(prefs.window_size)?;
                prefs.validate_font_dimensions()?;
                Ok(prefs)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn save(&self, path: &Path) -> Result<()> {
        validate_size(self.window_size)?;
        self.validate_font_dimensions()?;
        if let Some(shell) = &self.shell {
            validate_shell(shell)?;
        }
        save_json(self, path)
    }

    fn with_page_defaults(&self, page: Page) -> Option<Self> {
        let defaults = Self::default();
        Some(match page {
            Page::Theme => Self {
                theme: defaults.theme,
                ..self.clone()
            },
            Page::Font => Self {
                font_family: defaults.font_family,
                font_size: defaults.font_size,
                line_spacing: defaults.line_spacing,
                character_spacing: defaults.character_spacing,
                ..self.clone()
            },
            Page::Window => Self {
                window_size: defaults.window_size,
                notify_on_bell: defaults.notify_on_bell,
                ..self.clone()
            },
            Page::Shell => Self {
                shell: defaults.shell,
                login_shell: defaults.login_shell,
                session_persistence: defaults.session_persistence,
                command_decorations: defaults.command_decorations,
                ..self.clone()
            },
            Page::Shortcuts => Self {
                hint_shortcut: defaults.hint_shortcut,
                ..self.clone()
            },
            Page::About => return None,
        })
    }
}

pub(super) fn save_json(value: &impl Serialize, path: &Path) -> Result<()> {
    let dir = path.parent().context("Missing preferences directory")?;
    fs::create_dir_all(dir)?;
    let directory = fs::File::open(dir)
        .with_context(|| format!("Cannot open configuration directory {}", dir.display()))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(file.as_file_mut(), value)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    // The replacement is already visible even if syncing its directory fails.
    if let Err(err) = directory.sync_all() {
        eprintln!(
            "Replaced {}, but could not sync its directory: {err}. The save may not survive a power loss.",
            path.display()
        );
    }
    Ok(())
}

pub struct Store {
    pub(super) path: PathBuf,
    pub(super) fallback_notices: std::collections::HashSet<crate::workspace::WorkspaceId>,
    #[cfg(target_os = "linux")]
    pub(super) borderless: bool,
    pub prefs: Preferences,
    pub error: Option<String>,
    pub font_warning: Option<String>,
}
impl Entity for Store {
    type Event = Preferences;
}
impl SingletonEntity for Store {}

fn resolve_font(prefs: &mut Preferences, default_mono: &str) -> Option<String> {
    #[cfg(target_os = "linux")]
    if prefs.font_family.is_empty() {
        prefs.font_family = default_mono.into();
    }
    prefs.measure_font().err().map(|err| {
        let message = format!(
            "Cannot load {}: {err}. Using {default_mono} 13 pt.",
            prefs.font_family,
        );
        let defaults = Preferences::default();
        prefs.font_family = default_mono.into();
        prefs.font_size = defaults.font_size;
        prefs.cell = defaults.cell;
        if let Err(err) = prefs.measure_font() {
            return format!("{message} Default font failed: {err}.");
        }
        message
    })
}

pub fn install(ctx: &mut AppContext, path: PathBuf) {
    let update_path = path.with_file_name("last-update-check.json");
    let store = ctx.add_singleton_model(move |_| {
        let (mut prefs, error) = match Preferences::load(&path) {
            Ok(prefs) => (prefs, None),
            Err(err) => (
                Preferences::default(),
                Some(format!(
                    "Cannot read {}: {err}. Using defaults; fix the file and restart.",
                    path.display()
                )),
            ),
        };
        let (_, default_mono) = default_fonts().expect("Cannot discover default fonts");
        let font_warning = resolve_font(&mut prefs, default_mono);
        Store {
            path,
            fallback_notices: Default::default(),
            #[cfg(target_os = "linux")]
            borderless: false,
            prefs,
            error,
            font_warning,
        }
    });
    updates::install(ctx, &store, update_path);
}

#[derive(Clone, Copy, Debug)]
pub enum Field {
    Shell,
    Size,
    HintShortcut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Theme,
    Font,
    Window,
    Shell,
    Shortcuts,
    About,
}

#[derive(Default)]
pub struct SettingsPanel {
    page: Page,
    navigation: [MouseStateHandle; 6],
    about_links: [MouseStateHandle; crate::about::LINKS.len()],
    auto_check_updates: MouseStateHandle,
    check_for_updates: MouseStateHandle,
    view_release: MouseStateHandle,
    hint_shortcut: MouseStateHandle,
    fonts: Vec<(String, MouseStateHandle)>,
    pub choosing_font: bool,
    font: MouseStateHandle,
    smaller: MouseStateHandle,
    larger: MouseStateHandle,
    tighter: MouseStateHandle,
    looser: MouseStateHandle,
    auto_spacing: MouseStateHandle,
    narrower: MouseStateHandle,
    wider: MouseStateHandle,
    font_scroll: ClippedScrollStateHandle,
    themes: [MouseStateHandle; 8],
    shells: [MouseStateHandle; 5],
    session_persistence: [MouseStateHandle; 2],
    command_decorations: MouseStateHandle,
    done: MouseStateHandle,
    reset: MouseStateHandle,
    login: MouseStateHandle,
    custom: MouseStateHandle,
    size: MouseStateHandle,
    default_size: MouseStateHandle,
    notify_on_bell: MouseStateHandle,
    pub edit: Option<(Field, crate::input::Input)>,
    pub error: Option<String>,
    scroll: ClippedScrollStateHandle,
}

impl Workspace {
    pub fn select_settings_page(&mut self, page: Page) {
        if self.settings.page != page {
            self.settings.page = page;
            self.settings.scroll = Default::default();
            self.settings.choosing_font = false;
            self.settings.edit = None;
            self.settings.error = None;
            self.marked.clear();
        }
    }

    pub fn toggle_fonts(&mut self) {
        self.settings.edit = None;
        self.settings.error = None;
        if !self.settings.choosing_font {
            match font_families() {
                Ok(fonts) => self.settings.fonts = fonts,
                Err(err) => {
                    self.panel
                        .report_error(format!("Cannot list fonts: {err:#}"));
                    return;
                }
            }
        }
        self.settings.choosing_font = !self.settings.choosing_font;
    }
    pub fn show_settings(&mut self) {
        self.settings.choosing_font = false;
        self.panel.cancel();
        self.marked.clear();
        self.settings.edit = None;
        self.settings.error = None;
        self.panel.menu = Some(Menu::Settings);
    }
    pub fn submit_setting(&mut self, ctx: &mut ViewContext<Self>) {
        let mut prefs = self.prefs.clone();
        match &self.settings.edit {
            None => return self.panel.cancel(),
            Some((Field::HintShortcut, _)) => return,
            Some((Field::Shell, path)) => prefs.shell = Some(path.as_str().to_owned()),
            Some((Field::Size, input)) => {
                let size = input
                    .as_str()
                    .split_once(['x', 'X', '×'])
                    .and_then(|(w, h)| Some([w.trim().parse().ok()?, h.trim().parse().ok()?]));
                let Some(size) = size else {
                    self.settings.error = Some("Enter width x height, e.g. 1200x720".into());
                    return;
                };
                prefs.window_size = size;
            }
        }
        self.save_preferences(prefs, ctx);
    }
    pub fn restore_page_defaults(&mut self, page: Page, ctx: &mut ViewContext<Self>) {
        if let Some(prefs) = Store::as_ref(ctx).prefs.with_page_defaults(page) {
            self.save_preferences(prefs, ctx);
        }
    }
    pub fn save_preferences(&mut self, mut prefs: Preferences, ctx: &mut ViewContext<Self>) {
        #[cfg(target_os = "macos")]
        let enable_notifications = prefs.notify_on_bell && !self.prefs.notify_on_bell;
        let result = Store::handle(ctx).update(ctx, |store, ctx| -> Result<()> {
            if let Some(error) = &store.error {
                anyhow::bail!("{error}");
            }
            #[cfg(target_os = "linux")]
            if prefs.font_family.is_empty() {
                prefs.font_family = default_fonts()?.1.into();
            }
            if prefs.font_family != store.prefs.font_family
                || prefs.font_size != store.prefs.font_size
                || prefs.line_spacing != store.prefs.line_spacing
                || prefs.character_spacing != store.prefs.character_spacing
            {
                prefs.measure_font()?;
            } else {
                prefs.cell = store.prefs.cell;
            }
            prefs.save(&store.path)?;
            store.font_warning = None;
            store.prefs = prefs.clone();
            ctx.emit(prefs);
            Ok(())
        });
        match result {
            Ok(()) => {
                #[cfg(target_os = "macos")]
                if enable_notifications {
                    crate::bell::request_permission(ctx);
                }
                self.settings.choosing_font = false;
                self.settings.error = None;
                if self.settings.edit.take().is_some() {
                    self.marked.clear();
                }
            }
            Err(e) if self.settings.edit.is_some() => {
                self.settings.error = Some(format!("Not saved: {e:#}"));
            }
            Err(e) => self.panel.report_error(format!("Not saved: {e:#}")),
        }
    }
    pub fn preferences_panel(&self, update: &updates::Status) -> Box<dyn Element> {
        let c = self.colors;
        let prefs = &self.prefs;
        let radius = |size| CornerRadius::with_all(Radius::Pixels(size));
        let text = |label: &str, size, color| {
            Text::new_inline(label.to_owned(), self.ui, size)
                .with_clip(ClipConfig::ellipsis())
                .with_color(color)
                .copyable()
        };
        let item = |mouse: &MouseStateHandle,
                    id: &str,
                    selected: bool,
                    child: Box<dyn Element>,
                    action: Action| {
            let style = if selected {
                ButtonStyle::Selected
            } else if matches!(action, Action::SettingsPage(_)) {
                ButtonStyle::Quiet
            } else {
                ButtonStyle::Secondary
            };
            let row = control_button(c, mouse, child, Some(action), style, 10.);
            SavePosition::new(row, id).for_single_frame().finish()
        };
        let mut panel = Flex::column()
            .with_spacing(14.)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        panel.add_child(text("Settings", 22., c.fg));
        let mut navigation = Flex::row().with_spacing(4.);
        for (mouse, (page, label, id)) in self.settings.navigation.iter().zip([
            (Page::Theme, "Theme", "nav_theme"),
            (Page::Font, "Font", "nav_font"),
            (Page::Window, "Window", "nav_window"),
            (Page::Shell, "Shell", "nav_shell"),
            (Page::Shortcuts, "Shortcuts", "nav_shortcuts"),
            (Page::About, "About", "nav_about"),
        ]) {
            let selected = self.settings.page == page;
            let label = ConstrainedBox::new(
                Align::new(text(label, 13., if selected { c.fg } else { c.muted })).finish(),
            )
            .with_height(18.)
            .finish();
            navigation.add_child(
                Expanded::new(
                    if page == Page::Shortcuts { 1.35 } else { 1. },
                    item(mouse, id, selected, label, Action::SettingsPage(page)),
                )
                .finish(),
            );
        }
        panel.add_child(
            Container::new(navigation.finish())
                .with_uniform_padding(4.)
                .with_corner_radius(radius(11.))
                .with_background_color(c.bg)
                .finish(),
        );
        let validation = || {
            self.settings.error.as_deref().map(|error| {
                SavePosition::new(validation_message(c, self.ui, error), "settings_validation")
                    .for_single_frame()
                    .finish()
            })
        };
        let input_field = |input: &crate::input::Input, font| {
            let field = input_frame(c, input.view(font, 13., c, &self.marked, None, true), true);
            let field = SavePosition::new(input.with_text_cursor(field), "settings_input")
                .for_single_frame()
                .finish();
            if let Some(error) = validation() {
                Flex::column()
                    .with_spacing(4.)
                    .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                    .with_child(field)
                    .with_child(error)
                    .finish()
            } else {
                field
            }
        };
        let mut col = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_spacing(if matches!(self.settings.page, Page::Theme | Page::Shell) {
                10.
            } else {
                14.
            })
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        match self.settings.page {
            Page::Shortcuts => {
                let group = |name| {
                    Flex::column()
                        .with_spacing(6.)
                        .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .with_child(
                            SavePosition::new(
                                text(name, 16., c.fg),
                                &format!("shortcut_group_{name}"),
                            )
                            .for_single_frame()
                            .finish(),
                        )
                };
                let row = |label| {
                    Flex::row()
                        .with_spacing(6.)
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(Expanded::new(1., text(label, 13., c.fg)).finish())
                };
                let with_rows = |mut section: Flex, rows: shortcuts::Rows| {
                    for &(label, bindings) in rows {
                        let mut entry = row(label);
                        for binding in bindings {
                            entry.add_child(
                                Container::new(text(&binding.displayed(), 12., c.fg))
                                    .with_horizontal_padding(8.)
                                    .with_vertical_padding(4.)
                                    .with_corner_radius(radius(5.))
                                    .with_background_color(c.overlay(11))
                                    .finish(),
                            );
                        }
                        section.add_child(entry.finish());
                    }
                    section.finish()
                };
                let recording = matches!(self.settings.edit, Some((Field::HintShortcut, _)));
                let binding = if recording {
                    "Press shortcut…".to_owned()
                } else {
                    prefs.hint_shortcut.displayed()
                };
                let mut hints = group("Customizable").with_child(
                    row("Show keyboard hints")
                        .with_child(item(
                            &self.settings.hint_shortcut,
                            "hint_shortcut",
                            recording,
                            text(&binding, 13., c.fg),
                            Action::EditSetting(Field::HintShortcut),
                        ))
                        .finish(),
                );
                if recording {
                    let help = if cfg!(target_os = "macos") {
                        "Use a letter with ⌘, Ctrl+Shift, or Ctrl+Option. Esc cancels."
                    } else {
                        "Use a letter with Ctrl+Shift or Ctrl+Alt. Esc cancels."
                    };
                    hints.add_child(text(help, 13., c.muted));
                    if let Some(error) = validation() {
                        hints.add_child(error);
                    }
                }
                col.add_child(hints.finish());
                for &(name, rows) in shortcuts::GROUPS {
                    col.add_child(with_rows(group(name), rows));
                }
            }
            Page::Font => {
                let step = |mouse: &MouseStateHandle, id: &str, label: &str, next: Preferences| {
                    let enabled = &next != prefs;
                    let button = control_button(
                        c,
                        mouse,
                        text(label, 13., if enabled { c.fg } else { c.muted }),
                        enabled.then_some(Action::Apply(next)),
                        ButtonStyle::Secondary,
                        10.,
                    );
                    SavePosition::new(button, id).for_single_frame().finish()
                };
                let mut fonts = Flex::row()
                    .with_spacing(6.)
                    .with_cross_axis_alignment(CrossAxisAlignment::Center);
                fonts.add_child(text("Terminal font", 17., c.fg));
                fonts.add_child(
                    Expanded::new(
                        1.,
                        item(
                            &self.settings.font,
                            "font_picker",
                            self.settings.choosing_font,
                            text(
                                if self.settings.choosing_font {
                                    "Back to Font"
                                } else {
                                    &prefs.font_family
                                },
                                12.,
                                c.fg,
                            ),
                            Action::ToggleFonts,
                        ),
                    )
                    .finish(),
                );
                if !self.settings.choosing_font {
                    fonts.add_child(step(
                        &self.settings.smaller,
                        "font_smaller",
                        "−",
                        Preferences {
                            font_size: (prefs.font_size - 1).max(9),
                            ..prefs.clone()
                        },
                    ));
                    fonts.add_child(text(&format!("{} pt", prefs.font_size), 12., c.fg));
                    fonts.add_child(step(
                        &self.settings.larger,
                        "font_larger",
                        "+",
                        Preferences {
                            font_size: (prefs.font_size + 1).min(32),
                            ..prefs.clone()
                        },
                    ));
                }
                col.add_child(fonts.finish());
                if self.settings.choosing_font {
                    for (name, mouse) in &self.settings.fonts {
                        col.add_child(item(
                            mouse,
                            &format!("font_{name}"),
                            name == &prefs.font_family,
                            text(name, 13., c.fg),
                            Action::Apply(Preferences {
                                font_family: name.clone(),
                                ..prefs.clone()
                            }),
                        ));
                    }
                } else {
                    col.add_child(
                        Flex::row()
                            .with_spacing(6.)
                            .with_cross_axis_alignment(CrossAxisAlignment::Center)
                            .with_child(Expanded::new(1., text("Line spacing", 14., c.fg)).finish())
                            .with_child(step(
                                &self.settings.tighter,
                                "line_spacing_tighter",
                                "−",
                                Preferences {
                                    line_spacing: prefs.line_spacing.step(-1),
                                    ..prefs.clone()
                                },
                            ))
                            .with_child(text(&prefs.line_spacing.label(), 12., c.fg))
                            .with_child(step(
                                &self.settings.looser,
                                "line_spacing_looser",
                                "+",
                                Preferences {
                                    line_spacing: prefs.line_spacing.step(1),
                                    ..prefs.clone()
                                },
                            ))
                            .with_child(item(
                                &self.settings.auto_spacing,
                                "line_spacing_auto",
                                prefs.line_spacing == LineSpacing::AUTO,
                                text("Reset", 12., c.fg),
                                Action::Apply(Preferences {
                                    line_spacing: LineSpacing::AUTO,
                                    ..prefs.clone()
                                }),
                            ))
                            .finish(),
                    );
                    col.add_child(text(
                        "Automatic spacing follows the font and size.",
                        12.,
                        c.muted,
                    ));
                    col.add_child(
                        Flex::row()
                            .with_spacing(6.)
                            .with_cross_axis_alignment(CrossAxisAlignment::Center)
                            .with_child(
                                Expanded::new(1., text("Character spacing", 14., c.fg)).finish(),
                            )
                            .with_child(step(
                                &self.settings.narrower,
                                "character_spacing_narrower",
                                "−",
                                Preferences {
                                    character_spacing: prefs.character_spacing.saturating_sub(1),
                                    ..prefs.clone()
                                },
                            ))
                            .with_child(text(
                                &format!("+{} pt", prefs.character_spacing),
                                12.,
                                c.fg,
                            ))
                            .with_child(step(
                                &self.settings.wider,
                                "character_spacing_wider",
                                "+",
                                Preferences {
                                    character_spacing: (prefs.character_spacing + 1)
                                        .min(MAX_CHARACTER_SPACING),
                                    ..prefs.clone()
                                },
                            ))
                            .finish(),
                    );
                    col.add_child(text(
                        "Adds space between columns without scaling glyphs.",
                        12.,
                        c.muted,
                    ));
                }
            }
            Page::Window => {
                let [w, h] = prefs.window_size;
                let editing_size = matches!(self.settings.edit, Some((Field::Size, _)));
                col.add_child(
                    Flex::row()
                        .with_spacing(6.)
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(Expanded::new(1., text("New window size", 17., c.fg)).finish())
                        .with_child(item(
                            &self.settings.size,
                            "window_size",
                            editing_size,
                            text(&format!("{w} × {h} pt…"), 12., c.fg),
                            Action::EditSetting(Field::Size),
                        ))
                        .with_child(item(
                            &self.settings.default_size,
                            "default_size",
                            false,
                            text("Default", 12., c.fg),
                            Action::Apply(Preferences {
                                window_size: DEFAULT_SIZE,
                                ..prefs.clone()
                            }),
                        ))
                        .finish(),
                );
                if let Some((Field::Size, input)) = &self.settings.edit {
                    col.add_child(input_field(input, self.ui));
                    col.add_child(text(
                        "Enter dimensions in points, e.g. 1200x720. Return applies; Esc cancels.",
                        12.,
                        c.muted,
                    ));
                } else {
                    col.add_child(text(
                        "New and restored windows open at this size.",
                        13.,
                        c.muted,
                    ));
                }
                col.add_child(
                    Flex::row()
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(
                            Expanded::new(
                                1.,
                                text("Notify when a background terminal rings", 14., c.fg),
                            )
                            .finish(),
                        )
                        .with_child(item(
                            &self.settings.notify_on_bell,
                            "notify_on_bell",
                            prefs.notify_on_bell,
                            text(
                                if prefs.notify_on_bell {
                                    "✓  On"
                                } else {
                                    "Off"
                                },
                                13.,
                                c.fg,
                            ),
                            Action::Apply(Preferences {
                                notify_on_bell: !prefs.notify_on_bell,
                                ..prefs.clone()
                            }),
                        ))
                        .finish(),
                );
            }
            Page::Theme => {
                for (row_index, pair) in THEMES.chunks(2).enumerate() {
                    let mut row = Flex::row().with_spacing(12.);
                    for (j, &theme) in pair.iter().enumerate() {
                        let preview = theme.colors();
                        let selected = theme == prefs.theme;
                        let mut title = Flex::row()
                            .with_cross_axis_alignment(CrossAxisAlignment::Center)
                            .with_child(
                                Expanded::new(1., text(preview.name, 14., preview.fg)).finish(),
                            );
                        if selected {
                            title.add_child(text("✓", 14., preview.fg));
                        }
                        let mut swatches = Flex::row().with_spacing(4.);
                        for color in preview.ansi[0] {
                            let swatch = Container::new(Rect::new().finish())
                                .with_corner_radius(radius(3.))
                                .with_background_color(ColorU::from_u32(color))
                                .finish();
                            swatches.add_child(Expanded::new(1., swatch).finish());
                        }
                        let sample = Flex::column()
                            .with_main_axis_size(MainAxisSize::Min)
                            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                            .with_spacing(8.)
                            .with_child(title.finish())
                            .with_child(
                                ConstrainedBox::new(swatches.finish())
                                    .with_height(9.)
                                    .finish(),
                            )
                            .finish();
                        let card = Container::new(sample)
                            .with_horizontal_padding(12.)
                            .with_vertical_padding(8.)
                            .with_background_color(preview.bg)
                            .with_corner_radius(radius(6.))
                            .finish();
                        row.add_child(
                            Expanded::new(
                                1.,
                                item(
                                    &self.settings.themes[row_index * 2 + j],
                                    preview.name,
                                    selected,
                                    card,
                                    Action::Apply(Preferences {
                                        theme,
                                        ..prefs.clone()
                                    }),
                                ),
                            )
                            .finish(),
                        );
                    }
                    col.add_child(row.finish());
                }
            }
            Page::About => {
                let mut identity = Flex::column()
                    .with_main_axis_size(MainAxisSize::Min)
                    .with_spacing(4.);
                identity.add_child(
                    SavePosition::new(text(env!("CARGO_PKG_NAME"), 24., c.fg), "about_title")
                        .for_single_frame()
                        .finish(),
                );
                identity.add_child(text(
                    concat!("Version ", env!("CARGO_PKG_VERSION")),
                    13.,
                    c.muted,
                ));
                identity.add_child(
                    Flex::row()
                        .with_spacing(8.)
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(text("Automatically check for updates", 13., c.fg))
                        .with_child(item(
                            &self.settings.auto_check_updates,
                            "auto_check_updates",
                            prefs.auto_check_updates,
                            text(
                                if prefs.auto_check_updates {
                                    "✓  On"
                                } else {
                                    "Off"
                                },
                                13.,
                                c.fg,
                            ),
                            Action::Apply(Preferences {
                                auto_check_updates: !prefs.auto_check_updates,
                                ..prefs.clone()
                            }),
                        ))
                        .finish(),
                );
                match update {
                    updates::Status::Idle | updates::Status::Checking => {}
                    updates::Status::Current => {
                        identity.add_child(text("You're up to date.", 13., c.muted));
                    }
                    updates::Status::Available { version, .. } => {
                        identity.add_child(text(
                            &format!("Version {version} is available."),
                            13.,
                            c.fg,
                        ));
                    }
                    updates::Status::NoPackage(version) => {
                        identity.add_child(
                            Text::new(
                                format!("Version {version} has no download for this platform."),
                                self.ui,
                                13.,
                            )
                            .with_color(c.muted)
                            .copyable(),
                        );
                    }
                    updates::Status::Failed(err) => {
                        identity.add_child(validation_message(
                            c,
                            self.ui,
                            &format!("Could not check for updates: {err}"),
                        ));
                    }
                }
                let icon = Image::new(
                    AssetSource::Bundled {
                        path: crate::about::ICON_PATH,
                    },
                    CacheOption::BySize,
                )
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(14.)))
                .on_load_failure(text("Icon unavailable", 11., c.muted))
                .finish();
                col.add_child(
                    Flex::row()
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_spacing(16.)
                        .with_child(
                            SavePosition::new(
                                ConstrainedBox::new(icon)
                                    .with_width(80.)
                                    .with_height(80.)
                                    .finish(),
                                "about_icon",
                            )
                            .for_single_frame()
                            .finish(),
                        )
                        .with_child(Expanded::new(1., identity.finish()).finish())
                        .finish(),
                );
                col.add_child(text(crate::about::DESCRIPTION, 14., c.fg));
                for line in crate::about::DETAILS {
                    col.add_child(text(line, 13., c.muted));
                }
                let mut links = Flex::row().with_spacing(8.);
                for (mouse, (id, label, url)) in
                    self.settings.about_links.iter().zip(crate::about::LINKS)
                {
                    links.add_child(item(
                        mouse,
                        id,
                        false,
                        text(label, 13., c.accent),
                        Action::OpenAboutLink(url.into()),
                    ));
                }
                col.add_child(links.finish());
                col.add_child(text(
                    "Checks GitHub at most once a day. Install updates manually.",
                    12.,
                    c.muted,
                ));
            }
            Page::Shell => {
                let mut shell_row = Flex::row()
                    .with_spacing(8.)
                    .with_cross_axis_alignment(CrossAxisAlignment::Center)
                    .with_child(Expanded::new(1., text("Startup shell", 17., c.fg)).finish());
                let fish = [
                    "/opt/homebrew/bin/fish",
                    "/usr/local/bin/fish",
                    "/usr/bin/fish",
                ]
                .into_iter()
                .find(|p| validate_shell(p).is_ok());
                for (i, (label, path)) in [
                    ("System default", None),
                    ("zsh", Some("/bin/zsh")),
                    ("bash", Some("/bin/bash")),
                    ("sh", Some("/bin/sh")),
                    ("fish", fish),
                ]
                .into_iter()
                .enumerate()
                {
                    if (i == 4 && path.is_none())
                        || (cfg!(target_os = "linux")
                            && path.is_some_and(|shell| validate_shell(shell).is_err()))
                    {
                        continue;
                    }
                    shell_row.add_child(item(
                        &self.settings.shells[i],
                        label,
                        prefs.shell.as_deref() == path,
                        text(label, 13., c.fg),
                        Action::Apply(Preferences {
                            shell: path.map(String::from),
                            ..prefs.clone()
                        }),
                    ));
                }
                shell_row.add_child(item(
                    &self.settings.custom,
                    "shell_custom",
                    matches!(self.settings.edit, Some((Field::Shell, _))),
                    text("Custom…", 13., c.fg),
                    Action::EditSetting(Field::Shell),
                ));
                col.add_child(shell_row.finish());
                if let Some((Field::Shell, input)) = &self.settings.edit {
                    col.add_child(input_field(input, self.mono));
                    col.add_child(text(
                        "Enter an absolute path to the shell. Return to apply, Esc to cancel.",
                        12.,
                        c.muted,
                    ));
                } else if let Some(path) = &prefs.shell {
                    col.add_child(text(path, 13., c.muted));
                }
                if prefs.shell.is_some() {
                    col.add_child(
                        Flex::row()
                            .with_cross_axis_alignment(CrossAxisAlignment::Center)
                            .with_child(
                                Expanded::new(1., text("Run as login shell (-l)", 14., c.fg))
                                    .finish(),
                            )
                            .with_child(item(
                                &self.settings.login,
                                "login_shell",
                                prefs.login_shell,
                                text(if prefs.login_shell { "✓  On" } else { "Off" }, 13., c.fg),
                                Action::Apply(Preferences {
                                    login_shell: !prefs.login_shell,
                                    ..prefs.clone()
                                }),
                            ))
                            .finish(),
                    );
                }
                col.add_child(
                    Flex::row()
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(
                            Expanded::new(1., text("Terminal Command Decorations", 14., c.fg))
                                .finish(),
                        )
                        .with_child(item(
                            &self.settings.command_decorations,
                            "command_decorations",
                            prefs.command_decorations,
                            text(
                                if prefs.command_decorations {
                                    "✓  On"
                                } else {
                                    "Off"
                                },
                                13.,
                                c.fg,
                            ),
                            Action::Apply(Preferences {
                                command_decorations: !prefs.command_decorations,
                                ..prefs.clone()
                            }),
                        ))
                        .finish(),
                );
                col.add_child(text(
                    "Show command status beside the prompt. Integration starts in new local Bash and Zsh shells.",
                    13.,
                    c.muted,
                ));
                col.add_child(
                    Flex::column()
                        .with_spacing(4.)
                        .with_child(text("Session Persistence", 17., c.fg))
                        .with_child(text(
                            "Keep terminal sessions alive after quitting fterm.",
                            13.,
                            c.muted,
                        ))
                        .finish(),
                );
                for (mouse, (mode, id, label, description)) in
                    self.settings.session_persistence.iter().zip([
                        (
                            SessionPersistence::Auto,
                            "session_persistence_auto",
                            "Automatic (Recommended)",
                            "Use tmux when available, otherwise use a regular shell.",
                        ),
                        (
                            SessionPersistence::Disabled,
                            "session_persistence_disabled",
                            "Disabled",
                            "Start new terminals without tmux.",
                        ),
                    ])
                {
                    let selected = prefs.session_persistence == mode;
                    let details = Flex::column()
                        .with_spacing(4.)
                        .with_child(text(label, 14., c.fg))
                        .with_child(text(description, 13., c.muted))
                        .finish();
                    col.add_child(item(
                        mouse,
                        id,
                        selected,
                        Flex::row()
                            .with_spacing(8.)
                            .with_child(text(if selected { "●" } else { "○" }, 14., c.accent))
                            .with_child(Expanded::new(1., details).finish())
                            .finish(),
                        Action::Apply(Preferences {
                            session_persistence: mode,
                            ..prefs.clone()
                        }),
                    ));
                }
            }
        }
        let scroll = if self.settings.choosing_font {
            &self.settings.font_scroll
        } else {
            &self.settings.scroll
        };
        let content = if self.settings.page == Page::Theme {
            col.finish()
        } else {
            Container::new(col.finish())
                .with_uniform_padding(18.)
                .with_background_color(mix(c.surface(), c.bg, 60))
                .with_corner_radius(radius(12.))
                .finish()
        };
        let body = ClippedScrollable::vertical(
            scroll.clone(),
            content,
            ScrollbarWidth::Custom(4.),
            Fill::Solid(c.overlay(40)),
            Fill::Solid(c.overlay(90)),
            Fill::None,
        )
        .with_overlayed_scrollbar()
        .finish();
        panel.add_child(Expanded::new(1., body).finish());
        let page = self.settings.page;
        let restore_label = match page {
            Page::Theme => Some("Restore Default Theme"),
            Page::Font => Some("Restore Font Defaults"),
            Page::Window => Some("Restore Window Defaults"),
            Page::Shell => Some("Restore Shell Defaults"),
            Page::Shortcuts => Some("Restore Default Shortcuts"),
            Page::About => None,
        };
        let mut footer = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_main_axis_alignment(if restore_label.is_some() || page == Page::About {
                MainAxisAlignment::SpaceBetween
            } else {
                MainAxisAlignment::End
            })
            .with_cross_axis_alignment(CrossAxisAlignment::Center);
        if let Some(label) = restore_label {
            footer.add_child(
                SavePosition::new(
                    action_button(
                        c,
                        self.ui,
                        &self.settings.reset,
                        label,
                        Action::RestorePageDefaults(page),
                        ButtonStyle::Secondary,
                    ),
                    "restore_page_defaults",
                )
                .for_single_frame()
                .finish(),
            );
        }
        if page == Page::About {
            let checking = matches!(update, updates::Status::Checking);
            let mut actions = Flex::row()
                .with_spacing(8.)
                .with_cross_axis_alignment(CrossAxisAlignment::Center);
            actions.add_child(
                SavePosition::new(
                    control_button(
                        c,
                        &self.settings.check_for_updates,
                        text(
                            if checking {
                                "Checking…"
                            } else {
                                about::CHECK_FOR_UPDATES_LABEL
                            },
                            13.,
                            c.fg,
                        ),
                        (!checking).then_some(Action::CheckForUpdates),
                        ButtonStyle::Secondary,
                        14.,
                    ),
                    "check_for_updates",
                )
                .for_single_frame()
                .finish(),
            );
            if let updates::Status::Available { url, .. } = update {
                actions.add_child(action_button(
                    c,
                    self.ui,
                    &self.settings.view_release,
                    "View Release",
                    Action::OpenAboutLink(url.clone().into()),
                    ButtonStyle::Secondary,
                ));
            }
            footer.add_child(actions.finish());
        }
        footer.add_child(
            SavePosition::new(
                action_button(
                    c,
                    self.ui,
                    &self.settings.done,
                    "Done",
                    Action::Dismiss,
                    ButtonStyle::Primary,
                ),
                "settings_done",
            )
            .for_single_frame()
            .finish(),
        );
        panel.add_child(
            Flex::column()
                .with_spacing(8.)
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                .with_child(
                    ConstrainedBox::new(
                        Rect::new()
                            .with_background(Fill::Solid(c.overlay(36)))
                            .finish(),
                    )
                    .with_height(1.)
                    .finish(),
                )
                .with_child(footer.finish())
                .finish(),
        );
        ConstrainedBox::new(
            crate::sidebar::floating_panel(c, panel.finish())
                .with_uniform_padding(24.)
                .finish(),
        )
        .with_width(700.)
        .with_height(530.)
        .finish()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn panel_feedback_and_actions_are_readable_in_every_theme() {
        for theme in THEMES {
            let colors = theme.colors();
            for surface in [
                colors.bg,
                colors.surface(),
                colors.active_surface(),
                colors.selected_surface(5),
                colors.selected_surface(10),
            ] {
                assert!(
                    contrast(colors.muted, surface) >= 4.5,
                    "{theme:?}: muted text"
                );
                assert!(
                    contrast(colors.error_text, surface) >= 4.5,
                    "{theme:?}: error text"
                );
                assert!(
                    contrast(colors.focus_ring, surface) >= 3.,
                    "{theme:?}: focus ring"
                );
            }
            for accent in [colors.accent, colors.destructive()] {
                for emphasis in [0, 12, 24] {
                    let (fill, ink) = primary_colors(accent, emphasis);
                    assert!(
                        contrast(fill, ink) >= 4.5,
                        "{theme:?}: button at {emphasis}"
                    );
                }
            }
        }
    }
    use super::*;

    #[test]
    fn restoring_a_page_preserves_preferences_outside_it() {
        let prefs = Preferences {
            theme: Theme::Dracula,
            font_family: "Custom Mono".into(),
            font_size: 20,
            line_spacing: LineSpacing::Fixed(4),
            character_spacing: 2,
            window_size: [1200, 720],
            notify_on_bell: true,
            shell: Some("/bin/sh".into()),
            login_shell: false,
            session_persistence: SessionPersistence::Disabled,
            command_decorations: true,
            hint_shortcut: warpui::keymap::Keystroke::parse("ctrl-shift-K")
                .unwrap()
                .try_into()
                .unwrap(),
            sidebar_size: SidebarSize::Large,
            ..Preferences::default()
        };
        let original = serde_json::to_value(&prefs).unwrap();
        let defaults = serde_json::to_value(Preferences::default()).unwrap();
        let pages: [(Page, &[&str]); 5] = [
            (Page::Theme, &["theme"]),
            (
                Page::Font,
                &[
                    "font_family",
                    "font_size",
                    "line_spacing",
                    "character_spacing",
                ],
            ),
            (Page::Window, &["window_size", "notify_on_bell"]),
            (
                Page::Shell,
                &[
                    "shell",
                    "login_shell",
                    "session_persistence",
                    "command_decorations",
                ],
            ),
            (Page::Shortcuts, &["hint_shortcut"]),
        ];
        for (page, fields) in pages {
            let mut expected = original.clone();
            for &field in fields {
                expected[field] = defaults[field].clone();
            }
            let restored = prefs.with_page_defaults(page).unwrap();
            assert_eq!(
                serde_json::to_value(restored).unwrap(),
                expected,
                "{page:?}"
            );
        }
        assert!(prefs.with_page_defaults(Page::About).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn automatic_and_removed_fonts_use_the_system_monospace() {
        let (_, mono) = default_fonts().unwrap();
        let mut prefs = Preferences::default();
        assert_eq!(resolve_font(&mut prefs, mono), None);
        assert_eq!(prefs.font_family, mono);
        assert!(prefs.cell[0] > 0 && prefs.cell[1] > 0);
        prefs.font_size = 20;
        assert_eq!(resolve_font(&mut prefs, mono), None);
        assert_eq!(prefs.font_size, 20);
        prefs.font_family = "fterm Missing Font".into();
        let warning = resolve_font(&mut prefs, mono).unwrap();
        assert!(warning.contains("fterm Missing Font") && warning.contains(mono));
        assert_eq!(prefs.font_family, mono);
        assert_eq!(prefs.font_size, 13);
    }

    #[test]
    fn font_metrics_and_size_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut prefs = Preferences {
            font_family: if cfg!(target_os = "macos") {
                "Monaco"
            } else {
                default_fonts().unwrap().1
            }
            .into(),
            font_size: 20,
            ..Default::default()
        };
        prefs.measure_font().unwrap();
        assert!(prefs.cell[0] > 8 && prefs.cell[1] > 18);
        prefs.save(&path).unwrap();
        let mut loaded = Preferences::load(&path).unwrap();
        loaded.measure_font().unwrap();
        assert_eq!(loaded, prefs);
        loaded.font_family = "fterm Missing Font".into();
        assert!(loaded.measure_font().is_err());
    }

    #[test]
    fn increasing_font_size_increases_natural_cell_width() {
        let (_, mono) = default_fonts().unwrap();
        let mut prefs = Preferences {
            font_family: mono.into(),
            font_size: 12,
            ..Preferences::default()
        };
        prefs.measure_font().unwrap();
        let small_width = prefs.cell[0];

        prefs.font_size = 24;
        prefs.measure_font().unwrap();
        assert!(
            prefs.cell[0] > small_width + small_width / 2,
            "doubling the font size barely changed the cell width: {small_width} -> {}",
            prefs.cell[0]
        );
    }

    #[test]
    fn character_spacing_widens_cells_without_changing_height() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, br#"{"font_size":24}"#).unwrap();
        let mut prefs = Preferences::load(&path).unwrap();
        assert_eq!(prefs.character_spacing, 0);
        let (_, mono) = default_fonts().unwrap();
        assert_eq!(resolve_font(&mut prefs, mono), None);
        let [width, height] = prefs.cell;

        prefs.character_spacing = 2;
        prefs.measure_font().unwrap();
        assert_eq!(prefs.cell, [width + 2, height]);
        prefs.save(&path).unwrap();
        assert_eq!(Preferences::load(&path).unwrap().character_spacing, 2);

        fs::write(&path, br#"{"character_spacing":5}"#).unwrap();
        assert!(Preferences::load(&path).is_err());
    }

    #[test]
    fn line_spacing_scales_with_font_and_preserves_legacy_fixed_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, br#"{"font_size":13}"#).unwrap();
        let mut prefs = Preferences::load(&path).unwrap();
        assert_eq!(prefs.line_spacing, LineSpacing::AUTO);
        let (_, mono) = default_fonts().unwrap();
        assert_eq!(resolve_font(&mut prefs, mono), None);
        let [width, height] = prefs.cell;

        fs::write(&path, br#"{"line_spacing":0}"#).unwrap();
        prefs.line_spacing = Preferences::load(&path).unwrap().line_spacing;
        assert_eq!(prefs.line_spacing, LineSpacing::Fixed(0));
        prefs.measure_font().unwrap();
        assert_eq!(
            [width, height],
            [prefs.cell[0], prefs.cell[1] + prefs.cell[1] / 10]
        );
        prefs.font_size = 32;
        prefs.measure_font().unwrap();
        let [wide_width, wide_height] = prefs.cell;
        prefs.line_spacing = LineSpacing::Auto { adjustment: -1 };
        prefs.measure_font().unwrap();
        assert_eq!(prefs.cell, [wide_width, wide_height + wide_height / 10 - 1]);
        prefs.save(&path).unwrap();
        let mut loaded = Preferences::load(&path).unwrap();
        loaded.measure_font().unwrap();
        assert_eq!(loaded, prefs);

        loaded.line_spacing = LineSpacing::Auto {
            adjustment: MIN_LINE_ADJUSTMENT - 1,
        };
        assert!(loaded.save(&path).is_err());
        fs::write(&path, br#"{"line_spacing":13}"#).unwrap();
        assert!(Preferences::load(&path).is_err());
    }

    #[test]
    fn session_persistence_migrates_and_round_trips() {
        let mut prefs: Preferences = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(prefs.session_persistence, SessionPersistence::Auto);
        for (mode, value) in [
            (SessionPersistence::Disabled, "disabled"),
            (Preferences::default().session_persistence, "auto"),
        ] {
            prefs.session_persistence = mode;
            let json = serde_json::to_value(&prefs).unwrap();
            assert_eq!(json["session_persistence"], value);
            assert_eq!(serde_json::from_value::<Preferences>(json).unwrap(), prefs);
        }
    }

    #[test]
    fn invalid_session_persistence_is_not_silently_defaulted() {
        for json in [
            r#"{"session_persistence":"always"}"#,
            r#"{"session_persistence":false}"#,
        ] {
            assert!(serde_json::from_str::<Preferences>(json).is_err());
        }
    }

    #[test]
    fn automatic_update_checks_default_off_and_persist_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, br#"{"theme":"dark"}"#).unwrap();
        let mut prefs = Preferences::load(&path).unwrap();
        assert!(!prefs.auto_check_updates);
        for enabled in [true, false] {
            prefs.auto_check_updates = enabled;
            prefs.save(&path).unwrap();
            assert_eq!(
                Preferences::load(&path).unwrap().auto_check_updates,
                enabled
            );
        }
    }

    #[test]
    fn window_size_migrates_and_rejects_invalid_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, br#"{"theme":"dark"}"#).unwrap();
        let mut prefs = Preferences::load(&file).unwrap();
        assert_eq!(prefs.window_size, [1040, 660]);
        assert!(!prefs.notify_on_bell);
        prefs.notify_on_bell = true;
        prefs.window_size = [1200, 720];
        prefs.save(&file).unwrap();
        assert!(Preferences::load(&file).unwrap().notify_on_bell);
        prefs.window_size = [1200, 0];
        assert!(prefs.save(&file).is_err());
        assert_eq!(Preferences::load(&file).unwrap().window_size, [1200, 720]);
        fs::write(&file, br#"{"window_size":[9000,720]}"#).unwrap();
        assert!(Preferences::load(&file).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_settings_path_uses_home_config_directory() {
        assert_eq!(
            path(),
            std::env::home_dir()
                .unwrap()
                .join(".config/fterm/settings.json")
        );
    }

    #[test]
    fn restart_and_override_shell() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fterm/settings.json");
        let prefs = Preferences {
            theme: Theme::Dracula,
            shell: Some("/bin/sh".into()),
            login_shell: true,
            ..Preferences::default()
        };
        prefs.save(&file).unwrap();
        let loaded = Preferences::load(&file).unwrap();
        assert_eq!(loaded, prefs);
        let mut options = tty::Options::default();
        loaded.apply_shell(&mut options).unwrap();
        assert_eq!(
            options.shell,
            Some(tty::Shell::new("/bin/sh".into(), vec!["-l".into()]))
        );
        let command = tty::Shell::new("/bin/echo".into(), vec!["hello".into()]);
        let mut explicit = tty::Options {
            shell: Some(command.clone()),
            ..Default::default()
        };
        loaded.apply_shell(&mut explicit).unwrap();
        assert_eq!(explicit.shell, Some(command));
        assert!(!explicit.env.contains_key("SHELL"));
    }

    #[test]
    fn invalid_preferences_do_not_replace_last_good_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let mut prefs = Preferences::default();
        prefs.save(&file).unwrap();
        for bad in [
            "bash -c invalid",
            dir.path().to_str().unwrap(),
            file.to_str().unwrap(),
        ] {
            prefs.shell = Some(bad.into());
            assert!(prefs.save(&file).is_err());
            assert_eq!(Preferences::load(&file).unwrap(), Preferences::default());
        }
        fs::write(&file, br#"{"theme":"missing"}"#).unwrap();
        assert!(Preferences::load(&file).is_err());
    }
}
