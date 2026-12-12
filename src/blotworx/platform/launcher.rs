#[cfg(target_os = "emscripten")]
use crate::web_app::eframe;
use super::{assets, disc_setup, em2, input, updater, Engine, Options};
use anyhow::{Context, Result};
use egui::{Color32, FontId, Pos2, RichText, Sense, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use std::{path::{Path, PathBuf}, time::{Duration, Instant}};

const PAPER: Color32 = Color32::from_rgb(248, 233, 207);
const MUTED: Color32 = Color32::from_rgb(163, 166, 176);
const GOLD: Color32 = Color32::from_rgb(250, 190, 104);
const CYAN: Color32 = Color32::from_rgb(119, 218, 226);
const INK: Color32 = Color32::from_rgb(14, 17, 28);
const STEAM_APP: &str = "245300";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Game {
    EpicMickey,
    PowerOfTwo,
}

impl Game {
    fn title(self) -> &'static str {
        match self {
            Self::EpicMickey => "Epic Mickey",
            Self::PowerOfTwo => "Epic Mickey 2",
        }
    }

    fn validate(self, path: &Path) -> Option<PathBuf> {
        let root = assets::files_root(path);
        let valid = match self {
            Self::EpicMickey => disc_setup::valid_files(&root),
            Self::PowerOfTwo => em2::is_install(&root) && root.join("packfiles/levels.pak").is_file(),
        };
        valid.then_some(root)
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Mounts {
    em1: Option<PathBuf>,
    em2: Option<PathBuf>,
}

impl Mounts {
    fn storage() -> Result<PathBuf> {
        #[cfg(target_os = "android")]
        let base = crate::android_app::storage();
        #[cfg(target_os = "emscripten")]
        let base = crate::web_app::storage();
        #[cfg(not(any(target_os = "android", target_os = "emscripten")))]
        let base = dirs::data_local_dir();
        Ok(base.context("Local application storage is unavailable")?
            .join("Blotworx Engine").join("launcher.json"))
    }

    fn load() -> Self {
        Self::storage().ok().and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self) -> Result<()> {
        let file = Self::storage()?;
        let folder = file.parent().context("Launcher configuration has no folder")?;
        std::fs::create_dir_all(folder)?;
        let bytes = serde_json::to_vec_pretty(self)?;
        #[cfg(target_os = "emscripten")]
        {
            std::fs::write(file, bytes)?;
        }
        #[cfg(not(target_os = "emscripten"))]
        {
            use std::io::Write;
            let mut staging = tempfile::NamedTempFile::new_in(folder)?;
            staging.write_all(&bytes)?;
            staging.as_file().sync_all()?;
            staging.persist(file)?;
        }
        Ok(())
    }

    fn root(&self, game: Game) -> Option<PathBuf> {
        match game {
            Game::EpicMickey => self.em1.as_deref().and_then(|path| game.validate(path))
                .or_else(disc_setup::installed),
            Game::PowerOfTwo => self.em2.as_deref().and_then(|path| game.validate(path)),
        }
    }

    fn set(&mut self, game: Game, path: PathBuf) {
        match game {
            Game::EpicMickey => self.em1 = Some(path),
            Game::PowerOfTwo => self.em2 = Some(path),
        }
    }
}

pub(super) fn mounted_em1() -> Option<PathBuf> {
    Mounts::load().root(Game::EpicMickey)
}

pub(super) fn mounted_em2() -> Option<PathBuf> {
    Mounts::load().root(Game::PowerOfTwo).or_else(steam_em2)
}

fn steam_values(text: &str, key: &str) -> Vec<String> {
    text.lines().filter_map(|line| {
        let mut fields = line.trim().split('"').skip(1).step_by(2);
        fields.next().filter(|field| field.eq_ignore_ascii_case(key))?;
        Some(fields.next()?.replace("\\\\", "\\"))
    }).collect()
}

fn steam_em2() -> Option<PathBuf> {
    #[allow(unused_mut)]
    let mut roots: Vec<_> = std::env::var_os("STEAM_DIR").map(PathBuf::from).into_iter().collect();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Ok(query) = std::process::Command::new("reg.exe")
            .args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"])
            .creation_flags(0x08000000).output()
        {
            roots.extend(String::from_utf8_lossy(&query.stdout).lines().filter_map(|line| {
                let (_, path) = line.split_once("REG_SZ")?;
                Some(PathBuf::from(path.trim()))
            }));
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles(x86)") {
            roots.push(PathBuf::from(program_files).join("Steam"));
        }
    }
    #[cfg(target_os = "emscripten")]
    {
        let p = PathBuf::from("/game/em2");
        if Game::PowerOfTwo.validate(&p).is_some() {
            return Some(p);
        }
    }
    #[cfg(not(any(windows, target_os = "android", target_os = "emscripten")))]
    if let Some(home) = dirs::home_dir() {
        roots.extend([home.join(".steam/steam"), home.join(".local/share/Steam"),
            home.join(".var/app/com.valvesoftware.Steam/data/Steam")]);
        #[cfg(target_os = "macos")]
        roots.push(home.join("Library/Application Support/Steam"));
    }
    roots.into_iter().find_map(|steam| {
        let apps = steam.join("steamapps");
        let libraries = std::fs::read_to_string(apps.join("libraryfolders.vdf")).ok()
            .map(|index| steam_values(&index, "path")).unwrap_or_default();
        std::iter::once(apps).chain(libraries.into_iter().map(|path|
            PathBuf::from(path).join("steamapps"))).find_map(|apps| {
            let manifest = std::fs::read_to_string(apps.join(format!("appmanifest_{STEAM_APP}.acf"))).ok()?;
            let name = steam_values(&manifest, "installdir").into_iter().next()?;
            if !matches!(Path::new(&name).components().collect::<Vec<_>>().as_slice(),
                [std::path::Component::Normal(_)]) { return None; }
            Game::PowerOfTwo.validate(&apps.join("common").join(name))
        })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Online,
    Library,
    Mount(Game),
    Campaigns,
    Em1Title,
    Em1Levels,
    Em2Title,
    Em2Levels,
    Em2Starts(usize),
}

#[derive(Default)]
struct Navigation {
    selected: usize,
    last_direction: i32,
    repeat_at: Option<Instant>,
    buttons: u16,
}

impl Navigation {
    fn frame(&mut self, ui: &egui::Ui, count: usize, editing_path: bool) -> (bool, bool, bool) {
        let pad = input::poll();
        let edges = pad.buttons & !self.buttons;
        self.buttons = pad.buttons;
        let (key_move, enter, escape) = ui.input(|state| {
            let pressed = |key| state.key_pressed(key);
            let next = pressed(egui::Key::ArrowDown) || pressed(egui::Key::ArrowRight);
            let previous = pressed(egui::Key::ArrowUp) || pressed(egui::Key::ArrowLeft);
            (i32::from(next) - i32::from(previous), pressed(egui::Key::Enter), pressed(egui::Key::Escape))
        });
        let [x, y] = pad.left;
        let direction = if pad.buttons & 0x000a != 0 { 1 }
            else if pad.buttons & 0x0005 != 0 { -1 }
            else if x.abs().max(y.abs()) > 0.55 {
                if (if x.abs() > y.abs() { x } else { -y }) > 0. { 1 } else { -1 }
            } else { 0 };
        let now = Instant::now();
        let repeat = direction != 0 && (direction != self.last_direction
            || self.repeat_at.is_some_and(|time| now >= time));
        if repeat {
            let delay = if direction == self.last_direction { 120 } else { 310 };
            self.repeat_at = Some(now + Duration::from_millis(delay));
        }
        self.last_direction = direction;
        let delta = if repeat { direction } else if !editing_path { key_move } else { 0 };
        self.selected = (self.selected as i32 + delta).rem_euclid(count.max(1) as i32) as usize;
        ui.ctx().request_repaint_after(Duration::from_millis(24));
        (edges & 0x1000 != 0 || enter && !editing_path, edges & 0x2000 != 0 || escape, delta != 0)
    }
}

pub(super) fn decode_menu_art(bytes: &[u8]) -> Result<egui::ColorImage> {
    let (rgba, width, height) = crate::render_support::nif::decode_image_bytes(bytes)
        .context("Couldn’t decode the title background")?;
    Ok(egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba))
}

fn hosted() -> egui::Id { egui::Id::new("blotworx-launcher-hosted") }
fn return_request() -> egui::Id { egui::Id::new("blotworx-launcher-return") }
fn em1_level_request() -> egui::Id { egui::Id::new("blotworx-launcher-em1-level-select") }
fn level_request() -> egui::Id { egui::Id::new("blotworx-launcher-em2-level-select") }
#[cfg(feature = "blotworx-ui-render")]
fn em2_title_request() -> egui::Id { egui::Id::new("blotworx-launcher-em2-title") }

pub(super) fn is_hosted(context: &egui::Context) -> bool {
    context.data(|data| data.get_temp::<bool>(hosted()).unwrap_or(false))
}

pub(super) fn open_em1_levels(context: &egui::Context) {
    context.data_mut(|data| data.insert_temp(em1_level_request(), true));
}

pub(super) fn open_em2_levels(context: &egui::Context) {
    context.data_mut(|data| data.insert_temp(level_request(), true));
}

#[derive(Default)]
pub(super) struct PauseMenu {
    open: bool,
    start_held: bool,
    navigation: Navigation,
    #[cfg(feature = "blotworx-ui-render")]
    native: Option<super::ui_movie::PcStage>,
    #[cfg(feature = "blotworx-ui-render")]
    tried_native: bool,
}

impl PauseMenu {
    pub fn update(&mut self, context: &egui::Context, enabled: bool) -> bool {
        let buttons = input::poll().buttons;
        let start = buttons & 0x0010 != 0 && buttons & 0x0020 == 0;
        let escape = enabled && context.input(|input| {
            input.key_pressed(egui::Key::Escape) && !input.key_pressed(egui::Key::F10)
        });
        let toggle = enabled && (start && !self.start_held || escape && !self.open);
        self.start_held = start;
        if toggle {
            self.open = !self.open;
            self.navigation.selected = 0;
            self.navigation.buttons = buttons;
            if escape { context.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)); }
        }
        self.open
    }

    pub fn show(&mut self, ui: &mut egui::Ui, _root: &Path, _map_title: &str,
        _map: impl FnOnce() -> super::map_info::PauseMap,
        _preferences: &mut super::options_menu::Preferences) {
        if !self.open { return; }
        let context = ui.ctx().clone();
        #[cfg(feature = "blotworx-ui-render")]
        {
            if !self.tried_native {
                self.tried_native = true;
                match super::ui_movie::PcStage::load(_root, "UIPauseMenu.pak", "ui/flash/pausemenu/pausemenu.gfx") {
                    Ok(stage) => self.native = Some(stage),
                    Err(error) => log::warn!("EM2 pause menu movie: {error:#}"),
                }
            }
            if let Some(stage) = self.native.as_mut() {
                ui.painter().rect_filled(ui.max_rect(), 0., Color32::BLACK);
                stage.set_pause_map(_map());
                let properties = [("MapName", _map_title.to_owned().into())];
                match stage.present_menu(ui, &properties, _preferences) {
                    Ok(Some(super::ui_movie::PcAction::Resume)) => { self.open = false; return; }
                    Ok(Some(super::ui_movie::PcAction::Quit)) => { exit_game(&context); return; }
                    Ok(Some(super::ui_movie::PcAction::MainMenu)) => {
                        if is_hosted(&context) {
                            context.data_mut(|data| data.insert_temp(em2_title_request(), true));
                        } else { exit_game(&context); }
                        return;
                    }
                    Ok(_) => {
                        let hosted = is_hosted(&context);
                        let select = input::poll().buttons & 0x8000 != 0;
                        if hosted && select { open_em2_levels(&context); }
                        return;
                    }
                    Err(error) => {
                        log::warn!("EM2 pause movie presentation: {error:#}");
                        self.native = None;
                    }
                }
            }
        }
        let hosted = is_hosted(&context);
        let buttons = input::poll().buttons;
        let pad_edges = buttons & !self.navigation.buttons;
        self.navigation.buttons = buttons;
        let profile_name = match _preferences.profile {
            super::options_menu::Profile::Classic => "Classic",
            super::options_menu::Profile::ClassicPlus => "Classic+",
            super::options_menu::Profile::Remix => "Remix",
        };
        let area_label = if _map_title.is_empty() || _map_title == "UI_NoMap" {
            "Wasteland".to_owned()
        } else {
            _map_title.trim_start_matches("UI_").replace('_', " ")
        };
        if let Some(action) = super::native_ui::draw_pause_menu(
            &context,
            "EPIC MICKEY 2",
            &area_label,
            hosted,
            profile_name,
            None,
            &mut self.navigation.selected,
            pad_edges,
        ) {
            match action {
                super::native_ui::PauseAction::Resume => { self.open = false; }
                super::native_ui::PauseAction::CycleProfile => {
                    _preferences.profile = match _preferences.profile {
                        super::options_menu::Profile::Classic => super::options_menu::Profile::ClassicPlus,
                        super::options_menu::Profile::ClassicPlus => super::options_menu::Profile::Remix,
                        super::options_menu::Profile::Remix => super::options_menu::Profile::Classic,
                    };
                    let _ = _preferences.save();
                }
                super::native_ui::PauseAction::LevelSelect => { open_em2_levels(&context); }
                super::native_ui::PauseAction::OpenSettings => {
                    self.open = false;
                }
                super::native_ui::PauseAction::ExitToLauncher => { exit_game(&context); }
            }
        }
    }
}

pub(super) fn exit_game(context: &egui::Context) {
    if is_hosted(context) {
        context.data_mut(|data| data.insert_temp(return_request(), true));
    } else {
        context.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

pub(super) fn run(#[cfg(target_os = "android")] android_app: Option<android_activity::AndroidApp>) -> Result<()> {
    let mut mounts = Mounts::load();
    let detected = steam_em2();
    if mounts.root(Game::PowerOfTwo).is_none() {
        if let Some(root) = detected.clone() {
            mounts.set(Game::PowerOfTwo, root);
            if let Err(error) = mounts.save() { log::warn!("Save Steam mount: {error:#}"); }
        }
    }
    let steam_found = detected.is_some() && mounts.root(Game::PowerOfTwo) == detected;
    eframe::run_native("Blotworx Engine", eframe::NativeOptions {
        #[cfg(target_os = "android")]
        android_app,
        depth_buffer: 24,
        viewport: egui::ViewportBuilder::default().with_inner_size([1280., 800.])
            .with_min_inner_size([640., 480.]),
        ..Default::default()
    }, Box::new(move |cc| {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        cc.egui_ctx.data_mut(|data| data.insert_temp(hosted(), true));
        Ok(Box::new(Launcher {
            mounts,
            steam_found,
            page: Page::Home,
            navigation: Navigation::default(),
            setup: disc_setup::Setup::default(),
            updater: updater::Updater::on_launch(!cfg!(any(target_os = "android", target_os = "emscripten"))),
            shell_error: None,
            manual_path: String::new(),
            session: None,
            gl: cc.gl.clone(),
            em2_art: None,
            #[cfg(feature = "blotworx-ui-render")]
            em2_stage: None,
            #[cfg(feature = "blotworx-ui-render")]
            em2_preferences: super::options_menu::Preferences::load(),
            em1_levels: Vec::new(),
            em2_levels: Vec::new(),
            level_search: String::new(),
            online_game: Game::EpicMickey,
            online_join_input: String::new(),
            online_room_code: super::multiplayer::relay::generate_room_code(),
            online_username: std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .unwrap_or_else(|_| "Mickey".into()),
            online_character: super::multiplayer::lobby::LobbyCharacter::Mickey,
            online_color_slot: 0,
            online_campaign_slot: 0,
            online_split_screen: false,
            online_ready: false,
            online_settings: super::multiplayer::game_modes::LobbySettings::default(),
            online_map_em1: "Levels/MeanStreet_V1.Level".into(),
            online_map_em2: "YensidsLab.HouseStart".into(),
            online_custom_char_p1: String::new(),
            online_custom_char_p2: String::new(),
            online_char_search: String::new(),
            online_char_category: 0,
            online_char_catalog: Vec::new(),
            online_char_scanned: false,
            online_status_notice: None,
            online_lobby_browser: super::multiplayer::net::LobbyBrowser::new(),
            graphics_profile: super::options_menu::Preferences::load().profile,
        }))
    })).map_err(|error| anyhow::anyhow!(error.to_string()))
}

struct Launcher {
    mounts: Mounts,
    steam_found: bool,
    page: Page,
    navigation: Navigation,
    setup: disc_setup::Setup,
    updater: updater::Updater,
    shell_error: Option<String>,
    manual_path: String,
    session: Option<Box<dyn eframe::App>>,
    gl: Option<std::sync::Arc<eframe::glow::Context>>,
    em2_art: Option<egui::TextureHandle>,
    #[cfg(feature = "blotworx-ui-render")]
    em2_stage: Option<super::ui_movie::PcStage>,
    #[cfg(feature = "blotworx-ui-render")]
    em2_preferences: super::options_menu::Preferences,
    em1_levels: Vec<String>,
    em2_levels: Vec<em2::LevelChoice>,
    level_search: String,
    online_game: Game,
    online_join_input: String,
    online_room_code: String,
    online_username: String,
    online_character: super::multiplayer::lobby::LobbyCharacter,
    online_color_slot: u8,
    online_campaign_slot: u8,
    online_split_screen: bool,
    online_ready: bool,
    online_settings: super::multiplayer::game_modes::LobbySettings,
    online_map_em1: String,
    online_map_em2: String,
    online_custom_char_p1: String,
    online_custom_char_p2: String,
    online_char_search: String,
    online_char_category: usize,
    online_char_catalog: Vec<super::multiplayer::custom_characters::CustomCharacterEntry>,
    online_char_scanned: bool,
    online_status_notice: Option<String>,
    online_lobby_browser: super::multiplayer::net::LobbyBrowser,
    graphics_profile: super::options_menu::Profile,
}

impl Launcher {
    fn page(&mut self, page: Page) {
        self.page = page;
        self.navigation.selected = 0;
        self.shell_error = None;
        self.manual_path.clear();
    }

    fn mount(&mut self, game: Game, path: &Path) {
        match game.validate(path) {
            Some(root) => {
                self.mounts.set(game, root);
                if game == Game::PowerOfTwo {
                    self.em2_art = None;
                    #[cfg(feature = "blotworx-ui-render")]
                    { self.em2_stage = None; }
                    self.em2_levels.clear();
                    self.level_search.clear();
                    self.steam_found = false;
                }
                self.page(Page::Home);
                if let Err(error) = self.mounts.save() {
                    self.shell_error = Some(format!("Couldn’t save the game location. {error:#}"));
                }
            }
            None => self.shell_error = Some(match game {
                Game::EpicMickey => "Choose the extracted Epic Mickey Wii game folder.",
                Game::PowerOfTwo => "Choose the PC installation folder containing DEM2.exe and packfiles.",
            }.into()),
        }
    }

    fn play(&mut self, context: &egui::Context, game: Game) {
        let Some(root) = self.mounts.root(game) else {
            self.page(Page::Mount(game));
            return;
        };
        match game {
            Game::EpicMickey => {
                #[cfg(feature = "blotworx-ui-render")]
                {
                    self.start(context, game, root, None);
                }
                #[cfg(not(feature = "blotworx-ui-render"))]
                {
                    let _ = (context, root);
                    self.page(Page::Em1Title);
                }
            }
            Game::PowerOfTwo => {
                self.page(Page::Em2Title);
                #[cfg(feature = "blotworx-ui-render")]
                if self.em2_stage.is_none() {
                    self.em2_preferences = super::options_menu::Preferences::load();
                    self.em2_stage = match super::ui_movie::PcStage::load(
                        &root, "UIMainMenu.pak", "ui/flash/mainmenu/mainmenu.gfx",
                    ) {
                        Ok(stage) => Some(stage),
                        Err(error) => { log::warn!("EM2 main menu movie: {error:#}"); None }
                    };
                }
                if self.em2_art.is_none() {
                    self.em2_art = em2::menu_art(context, &root).map_err(|error| {
                        log::warn!("EM2 menu art: {error:#}");
                        error
                    }).ok();
                }
            }
        }
    }

    fn start(&mut self, context: &egui::Context, game: Game, root: PathBuf, level: Option<String>) {
        self.start_configured(context, game, root, level, None, None, false, 0);
    }

    #[allow(clippy::too_many_arguments)]
    fn start_configured(
        &mut self,
        context: &egui::Context,
        game: Game,
        root: PathBuf,
        level: Option<String>,
        join_target: Option<String>,
        host_room: Option<String>,
        split_screen: bool,
        save_slot: usize,
    ) {
        let result: Result<Options> = super::options().map(|mut options| {
            options.root = Some(root.clone());
            options.updates = false;
            options.shared_playtest = game == Game::PowerOfTwo;
            options.graphics_profile = Some(self.graphics_profile);
            options.split_screen = split_screen;
            options.save_slot = save_slot;
            options.mp_em1_root = self.mounts.root(Game::EpicMickey);
            options.mp_em2_root = self.mounts.root(Game::PowerOfTwo);
            options.mp_settings = Some(self.online_settings.clone());
            if self.online_settings.custom_characters_enabled {
                if !self.online_custom_char_p1.is_empty() {
                    options.mp_custom_char_p1 = Some(self.online_custom_char_p1.clone());
                }
                if !self.online_custom_char_p2.is_empty() {
                    options.mp_custom_char_p2 = Some(self.online_custom_char_p2.clone());
                }
            }
            if join_target.is_some() || host_room.is_some() || split_screen || self.online_settings.game_mode != super::multiplayer::game_modes::GameMode::CampaignCoop {
                options.mp_username = Some(self.online_username.clone());
                options.mp_character = Some(self.online_character);
                options.mp_color_slot = Some(self.online_color_slot);
            }
            if let Some(target) = join_target {
                options.join = Some(target);
            }
            if let Some(room) = host_room {
                options.host_room = Some(room);
            }
            if let Some(level) = level { options.level = level; }
            options
        });
        match result {
            Ok(options) => {
                self.session = Some(match game {
                    Game::EpicMickey => Box::new(Engine::new(context, options)),
                    Game::PowerOfTwo => em2::start_app(context, options, root, std::sync::mpsc::channel().0),
                });
                context.request_repaint();
            }
            Err(error) => self.shell_error = Some(format!("Couldn’t start {}. {error:#}", game.title())),
        }
    }

    fn em1_level_select(&mut self) {
        let Some(root) = self.mounts.root(Game::EpicMickey) else {
            self.page(Page::Mount(Game::EpicMickey));
            return;
        };
        self.page(Page::Em1Levels);
        if self.em1_levels.is_empty() {
            match assets::available_levels(&root) {
                Ok(levels) => self.em1_levels = levels,
                Err(error) => self.shell_error = Some(format!("Couldn’t read EM1 levels. {error:#}")),
            }
        }
    }

    fn em2_level_select(&mut self) {
        let Some(root) = self.mounts.root(Game::PowerOfTwo) else {
            self.page(Page::Mount(Game::PowerOfTwo));
            return;
        };
        self.page(Page::Em2Levels);
        if self.em2_levels.is_empty() {
            match em2::level_catalog(&root) {
                Ok(levels) => self.em2_levels = levels,
                Err(error) => self.shell_error = Some(format!("Couldn’t read EM2 levels. {error:#}")),
            }
        }
    }

    fn go_back(&mut self) {
        self.page(match self.page {
            Page::Mount(_) => Page::Library,
            Page::Em1Levels => Page::Em1Title,
            Page::Em2Levels => Page::Em2Title,
            Page::Em2Starts(_) => Page::Em2Levels,
            _ => Page::Home,
        });
    }

    fn start_em2(&mut self, context: &egui::Context) {
        if let Some(root) = self.mounts.root(Game::PowerOfTwo) {
            self.start(context, Game::PowerOfTwo, root, Some("YensidsLab.HouseStart".into()));
        } else {
            self.page(Page::Mount(Game::PowerOfTwo));
        }
    }

    #[cfg(feature = "blotworx-ui-render")]
    fn present_em2_menu(&mut self, ui: &mut egui::Ui) -> bool {
        let buttons = input::poll().buttons;
        if buttons & !self.navigation.buttons & 0x8000 != 0 || ui.input(|state| state.key_pressed(egui::Key::F10)) {
            self.navigation.buttons = buttons;
            self.em2_level_select();
            return false;
        }
        let Some(stage) = self.em2_stage.as_mut() else { return false; };
        match stage.present_menu(ui, &[], &mut self.em2_preferences) {
            Ok(Some(super::ui_movie::PcAction::Start)) => { self.start_em2(ui.ctx()); false }
            Ok(Some(super::ui_movie::PcAction::Quit)) => { self.go_back(); false }
            // The original menu can briefly render a transparent frame when
            // moving between pages. It still owns Back and the other inputs.
            Ok(_) => true,
            Err(error) => {
                log::warn!("EM2 main menu presentation: {error:#}");
                self.em2_stage = None;
                false
            }
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let page = self.page;
        if page == Page::Em2Title { ui.painter().rect_filled(ui.max_rect(), 0., Color32::BLACK); }
        else { paint_background(ui); }
        #[cfg(feature = "blotworx-ui-render")]
        let native_menu = page == Page::Em2Title && self.present_em2_menu(ui);
        #[cfg(not(feature = "blotworx-ui-render"))]
        let native_menu = false;
        if self.page != page || self.session.is_some() { return; }
        let path_id = egui::Id::new("launcher-mount-path");
        let search_id = egui::Id::new("launcher-em2-search");
        let editing = ui.memory(|memory| memory.has_focus(path_id) || memory.has_focus(search_id));
        let matching: Vec<_> = if page == Page::Em2Levels {
            let query = self.level_search.trim().to_ascii_lowercase();
            self.em2_levels.iter().enumerate().filter(|(_, level)| {
                level.name.to_ascii_lowercase().contains(&query)
                    || level.starts.iter().any(|(name, _)| name.to_ascii_lowercase().contains(&query))
            }).map(|(index, _)| index).collect()
        } else { Vec::new() };
        let matching_em1: Vec<_> = if page == Page::Em1Levels {
            let query = self.level_search.trim().to_ascii_lowercase();
            self.em1_levels.iter().enumerate()
                .filter(|(_, level)| level.to_ascii_lowercase().contains(&query))
                .map(|(index, _)| index).collect()
        } else { Vec::new() };
        let browse = usize::from(!cfg!(target_os = "android"));
        if native_menu {
            self.navigation.buttons = input::poll().buttons;
            ui.ctx().request_repaint_after(Duration::from_millis(16));
            return;
        }
        let count = match page {
            Page::Home => 6,
            Page::Online => 4,
            Page::Library => 4,
            Page::Mount(Game::EpicMickey) => 3 + browse,
            Page::Mount(Game::PowerOfTwo) => 2 + browse,
            Page::Campaigns => 1,
            Page::Em1Title => 3,
            Page::Em1Levels => matching_em1.len() + 1,
            Page::Em2Title => 3,
            Page::Em2Levels => matching.len() + 1,
            Page::Em2Starts(index) => self.em2_levels[index].starts.len() + 1,
        };
        let (activate, back, moved) = self.navigation.frame(ui, count, editing);
        if back && page != Page::Home {
            self.go_back();
            return;
        }
        let selected = self.navigation.selected;
        let available = ui.available_width();
        let width = (available - 48.).clamp(250., 966.);
        let left = ((available - width) * 0.5).max(0.);
        let top = (ui.available_height() * 0.09).clamp(18., 62.);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(top);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                ui.add_space(left);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 12.;
                    let hit = |i| (selected == i, activate && selected == i, moved && selected == i);
                    match page {
                        Page::Home => {
                            brand(ui);
                            ui.add_space(22.);
                            ui.label(RichText::new("Play").size(25.).strong().color(PAPER));
                            let title = |game| match game {
                                Game::EpicMickey => ("Epic Mickey", "Wii campaign", GOLD),
                                Game::PowerOfTwo => ("Epic Mickey 2", "The Power of Two", CYAN),
                            };
                            let roots = [self.mounts.root(Game::EpicMickey).is_some(),
                                self.mounts.root(Game::PowerOfTwo).is_some()];
                            let games = [Game::EpicMickey, Game::PowerOfTwo];
                            let show_game = |ui: &mut egui::Ui, index: usize, width: f32| {
                                let (name, subtitle, accent) = title(games[index]);
                                card(ui, width, 154., name, subtitle,
                                     if roots[index] { "Play" } else { "Set up" }, accent, hit(index))
                            };
                            let chosen = if width >= 570. {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 14.;
                                    let half = (width - 14.) / 2.;
                                    let one = show_game(ui, 0, half);
                                    let two = show_game(ui, 1, half);
                                    one.then_some(games[0]).or(two.then_some(games[1]))
                                }).inner
                            } else {
                                let one = show_game(ui, 0, width);
                                let two = show_game(ui, 1, width);
                                one.then_some(games[0]).or(two.then_some(games[1]))
                            };
                            if let Some(game) = chosen { self.play(ui.ctx(), game); }
                            if row(ui, width, "Online Multiplayer (Up to 16 Players)", hit(2)) { self.page(Page::Online); }
                            let profile_label = match self.graphics_profile {
                                super::options_menu::Profile::Classic => "Graphics Profile: Classic",
                                super::options_menu::Profile::ClassicPlus => "Graphics Profile: Classic+",
                                super::options_menu::Profile::Remix => "Graphics Profile: Remix",
                            };
                            if row(ui, width, profile_label, hit(3)) {
                                self.graphics_profile = match self.graphics_profile {
                                    super::options_menu::Profile::Classic => super::options_menu::Profile::ClassicPlus,
                                    super::options_menu::Profile::ClassicPlus => super::options_menu::Profile::Remix,
                                    super::options_menu::Profile::Remix => super::options_menu::Profile::Classic,
                                };
                                let mut prefs = super::options_menu::Preferences::load();
                                prefs.profile = self.graphics_profile;
                                let _ = prefs.save();
                            }
                            if row(ui, width, "Manage games", hit(4)) { self.page(Page::Library); }
                            if row(ui, width, "Custom campaigns", hit(5)) { self.page(Page::Campaigns); }
                        }
                        Page::Online => {
                            use super::multiplayer::{
                                custom_characters::{scan_owned_characters, CHARACTER_CATEGORIES},
                                game_modes::{GameMode, FUTURE_GAME_MODES},
                            };
                            if !self.online_char_scanned {
                                let e1 = self.mounts.root(Game::EpicMickey);
                                let e2 = self.mounts.root(Game::PowerOfTwo);
                                self.online_char_catalog =
                                    scan_owned_characters(e1.as_deref(), e2.as_deref());
                                self.online_char_scanned = true;
                            }
                            heading(ui, "Online Multiplayer Lobby");
                            ui.label(
                                RichText::new(
                                    "Configure game mode, map, lobby rules, and cross-game characters (EM1 ↔ EM2), then host or join up to 16 players.",
                                )
                                .color(MUTED),
                            );
                            ui.add_space(6.0);

                            // ── 1. GAME MODE CARDS ──
                            ui.label(RichText::new("GAME MODE").color(GOLD).strong().size(12.0));
                            ui.horizontal_wrapped(|ui| {
                                for mode in GameMode::ALL {
                                    let selected = self.online_settings.game_mode == mode;
                                    let title = match mode.badge() {
                                        Some(b) => format!("{}  [{b}]", mode.label()),
                                        None => mode.label().to_owned(),
                                    };
                                    let fill = if selected {
                                        Color32::from_rgb(30, 56, 98)
                                    } else {
                                        Color32::from_rgb(18, 22, 34)
                                    };
                                    let stroke_col = if selected {
                                        Color32::from_rgb(90, 178, 255)
                                    } else {
                                        Color32::from_rgb(52, 62, 82)
                                    };
                                    let btn = egui::Button::new(
                                        RichText::new(title).color(PAPER).strong(),
                                    )
                                    .fill(fill)
                                    .stroke(Stroke::new(1.5, stroke_col))
                                    .min_size(Vec2::new(155.0, 34.0));
                                    if ui.add(btn).on_hover_text(mode.description()).clicked() {
                                        self.online_settings.game_mode = mode;
                                    }
                                }
                                for &(future_name, future_desc) in FUTURE_GAME_MODES {
                                    let btn = egui::Button::new(
                                        RichText::new(format!("{future_name} [Soon]")).color(MUTED),
                                    )
                                    .fill(Color32::from_rgb(14, 17, 26))
                                    .stroke(Stroke::new(1.0, Color32::from_rgb(38, 44, 58)))
                                    .min_size(Vec2::new(145.0, 34.0));
                                    ui.add_enabled(false, btn).on_disabled_hover_text(future_desc);
                                }
                            });
                            ui.label(
                                RichText::new(self.online_settings.game_mode.description())
                                    .color(MUTED)
                                    .size(12.5),
                            );
                            ui.add_space(8.0);

                            // ── 2. TWO-COLUMN LOBBY SETTINGS & ROOM CONNECTION ──
                            egui::ScrollArea::vertical().max_height(430.0).show(ui, |ui| {
                                ui.columns(2, |cols| {
                                    // LEFT COLUMN: Game, Map, Mode Rules, Custom Characters
                                    let left = &mut cols[0];
                                    left.label(RichText::new("MATCH & MAP").color(GOLD).strong().size(12.0));
                                    left.horizontal_wrapped(|ui| {
                                        ui.selectable_value(&mut self.online_game, Game::EpicMickey, "Epic Mickey (Wii)");
                                        ui.selectable_value(&mut self.online_game, Game::PowerOfTwo, "Epic Mickey 2 (PC)");
                                    });
                                    match self.online_game {
                                        Game::EpicMickey => {
                                            left.horizontal_wrapped(|ui| {
                                                ui.label(RichText::new("Map:").color(PAPER));
                                                for (lbl, path) in [
                                                    ("Mean Street", "Levels/MeanStreet_V1.Level"),
                                                    ("Gremlin Village", "Levels/GV_ZoneA_Start.Level"),
                                                    ("Dark Beauty Castle", "Levels/DBC_Start_1st.Level"),
                                                    ("OsTown", "Levels/TL_Minihub.Level"),
                                                    ("Lonesome Manor", "Levels/HM_Start.Level"),
                                                    ("Ventureland", "Levels/PotW_Tortooga_Start.Level"),
                                                ] {
                                                    if ui.selectable_label(
                                                        self.online_map_em1.eq_ignore_ascii_case(path),
                                                        lbl,
                                                    ).clicked() {
                                                        self.online_map_em1 = path.to_owned();
                                                    }
                                                }
                                            });
                                        }
                                        Game::PowerOfTwo => {
                                            left.horizontal_wrapped(|ui| {
                                                ui.label(RichText::new("Map:").color(PAPER));
                                                for (lbl, state) in [
                                                    ("Yen Sid's Lab", "YensidsLab.HouseStart"),
                                                    ("Dark Beauty Castle", "darkbeautycastle_v1.stream_1"),
                                                    ("Mean Street South", "MeanStreet_South.Visit1"),
                                                    ("OsTown", "OST_Center.Visit1"),
                                                    ("Bog Easy", "BogEasy.Visit1"),
                                                ] {
                                                    if ui.selectable_label(
                                                        self.online_map_em2.eq_ignore_ascii_case(state),
                                                        lbl,
                                                    ).clicked() {
                                                        self.online_map_em2 = state.to_owned();
                                                    }
                                                }
                                            });
                                        }
                                    }

                                    left.add_space(6.0);
                                    left.label(RichText::new("LOBBY RULES").color(GOLD).strong().size(12.0));
                                    left.horizontal_wrapped(|ui| {
                                        ui.add(egui::Slider::new(&mut self.online_settings.max_players, 2..=16).text("Max Players"));
                                        ui.checkbox(&mut self.online_settings.player_collision, "Player Collision");
                                        ui.checkbox(&mut self.online_settings.friendly_fire, "Friendly Fire");
                                    });
                                    left.horizontal_wrapped(|ui| {
                                        ui.checkbox(&mut self.online_settings.proximity_voice, "Proximity Voice");
                                        if self.online_settings.proximity_voice {
                                            ui.add(egui::Slider::new(&mut self.online_settings.voice_range, 8.0..=60.0).suffix("m"));
                                        }
                                    });

                                    match self.online_settings.game_mode {
                                        GameMode::CampaignCoop => {
                                            left.horizontal_wrapped(|ui| {
                                                ui.checkbox(&mut self.online_settings.shared_checkpoints, "Shared Checkpoints");
                                                ui.label(RichText::new("Save Slot:").color(PAPER));
                                                for slot in 0..3u8 {
                                                    ui.selectable_value(&mut self.online_campaign_slot, slot, format!("{}", slot + 1));
                                                }
                                            });
                                        }
                                        GameMode::PropHunt => {
                                            left.label(RichText::new("PROP HUNT SETTINGS (Static Level State)").color(Color32::from_rgb(100, 235, 165)).strong().size(11.5));
                                            left.add(egui::Slider::new(&mut self.online_settings.prop_hunt.round_seconds, 60..=420).text("Round Length (s)"));
                                            left.add(egui::Slider::new(&mut self.online_settings.prop_hunt.hide_seconds, 10..=60).text("Hide Phase (s)"));
                                            left.add(egui::Slider::new(&mut self.online_settings.prop_hunt.taunt_interval_seconds, 0..=60).text("Auto-Taunt (0=Manual)"));
                                            left.add(egui::Slider::new(&mut self.online_settings.prop_hunt.wrong_shot_penalty, 0..=3).text("Hunter Miss Penalty HP"));
                                            left.horizontal_wrapped(|ui| {
                                                ui.checkbox(&mut self.online_settings.prop_hunt.allow_mid_round_morph, "Allow Mid-Round Morph");
                                                ui.add(egui::Slider::new(&mut self.online_settings.prop_hunt.prop_speed_boost, 1.0..=1.5).text("Prop Speed"));
                                            });
                                        }
                                        GameMode::Sandbox => {
                                            left.label(RichText::new("SANDBOX SETTINGS (GMod Style)").color(Color32::from_rgb(100, 195, 255)).strong().size(11.5));
                                            left.horizontal_wrapped(|ui| {
                                                ui.checkbox(&mut self.online_settings.sandbox.static_world, "Static World (Freeze AI/Cutscenes)");
                                                ui.checkbox(&mut self.online_settings.sandbox.allow_noclip, "Allow Noclip (V)");
                                            });
                                            left.horizontal_wrapped(|ui| {
                                                ui.checkbox(&mut self.online_settings.sandbox.god_mode, "God Mode");
                                                ui.checkbox(&mut self.online_settings.sandbox.infinite_brush, "Infinite Paint/Thinner");
                                            });
                                            left.add(egui::Slider::new(&mut self.online_settings.sandbox.speed_multiplier, 0.5..=3.0).text("Move Speed"));
                                            left.add(egui::Slider::new(&mut self.online_settings.sandbox.max_spawned_props, 16..=256).text("Prop Cap"));
                                        }
                                    }

                                    left.add_space(6.0);
                                    left.horizontal_wrapped(|ui| {
                                        ui.checkbox(
                                            &mut self.online_settings.custom_characters_enabled,
                                            RichText::new(format!(
                                                "Enable Custom Characters ({} from EM1 + EM2)",
                                                self.online_char_catalog.len()
                                            ))
                                            .color(GOLD)
                                            .strong(),
                                        );
                                    });
                                    if self.online_settings.custom_characters_enabled {
                                        left.horizontal_wrapped(|ui| {
                                            ui.label(RichText::new("Filter:").color(PAPER));
                                            ui.add(egui::TextEdit::singleline(&mut self.online_char_search).desired_width(140.0).hint_text("Gremlin, Pete, Ortensia..."));
                                            if ui.selectable_label(self.online_custom_char_p1.is_empty(), "Default Mickey").clicked() {
                                                self.online_custom_char_p1.clear();
                                            }
                                        });
                                        left.horizontal_wrapped(|ui| {
                                            for (idx, &cat) in CHARACTER_CATEGORIES.iter().enumerate() {
                                                ui.selectable_value(&mut self.online_char_category, idx, cat);
                                            }
                                        });
                                        let q = self.online_char_search.trim().to_ascii_lowercase();
                                        let cat_name = CHARACTER_CATEGORIES
                                            .get(self.online_char_category)
                                            .copied()
                                            .unwrap_or("All");
                                        egui::ScrollArea::vertical().id_salt("lobby_chars").max_height(130.0).show(left, |ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                for entry in &self.online_char_catalog {
                                                    if cat_name != "All" && entry.category != cat_name {
                                                        continue;
                                                    }
                                                    if !q.is_empty() && !entry.display_name.to_ascii_lowercase().contains(&q) {
                                                        continue;
                                                    }
                                                    let sel = self.online_custom_char_p1.eq_ignore_ascii_case(&entry.id);
                                                    let resp = ui.selectable_label(
                                                        sel,
                                                        format!("[{}] {}", entry.source.tag(), entry.display_name),
                                                    );
                                                    if resp.clicked() {
                                                        self.online_custom_char_p1 = entry.id.clone();
                                                    }
                                                    if resp.secondary_clicked() {
                                                        self.online_custom_char_p2 = entry.id.clone();
                                                    }
                                                }
                                            });
                                        });
                                        left.label(RichText::new("Left-click: P1 Character · Right-click: Split-Screen P2 Character (EM1 ↔ EM2 cross-game!)").color(MUTED).size(11.0));
                                    }

                                    // RIGHT COLUMN: Profile, Color, Room Hosting, Joining, Launch
                                    let right = &mut cols[1];
                                    right.label(RichText::new("PLAYER PROFILE").color(GOLD).strong().size(12.0));
                                    right.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new("Name:").color(PAPER));
                                        ui.add(egui::TextEdit::singleline(&mut self.online_username).desired_width(150.0).char_limit(24));
                                        ui.checkbox(&mut self.online_ready, "Ready");
                                    });
                                    if !self.online_settings.custom_characters_enabled {
                                        right.horizontal_wrapped(|ui| {
                                            ui.label(RichText::new("Hero:").color(PAPER));
                                            ui.selectable_value(&mut self.online_character, super::multiplayer::lobby::LobbyCharacter::Mickey, "Mickey");
                                            ui.selectable_value(&mut self.online_character, super::multiplayer::lobby::LobbyCharacter::Oswald, "Oswald");
                                        });
                                    } else {
                                        let p1_lbl = self.online_char_catalog.iter()
                                            .find(|c| c.id.eq_ignore_ascii_case(&self.online_custom_char_p1))
                                            .map(|c| format!("[{}] {}", c.source.tag(), c.display_name))
                                            .unwrap_or_else(|| "Default Mickey".into());
                                        let p2_lbl = self.online_char_catalog.iter()
                                            .find(|c| c.id.eq_ignore_ascii_case(&self.online_custom_char_p2))
                                            .map(|c| format!("[{}] {}", c.source.tag(), c.display_name))
                                            .unwrap_or_else(|| "Blue-Pants Mickey / Oswald".into());
                                        right.label(RichText::new(format!("P1 Character: {p1_lbl}")).color(Color32::from_rgb(130, 225, 255)));
                                        if self.online_split_screen {
                                            right.label(RichText::new(format!("P2 Character: {p2_lbl}")).color(Color32::from_rgb(145, 240, 175)));
                                        }
                                    }
                                    right.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new("Shorts:").color(PAPER));
                                        for (idx, pcol) in super::multiplayer::protocol::PANTS_PALETTE.iter().enumerate() {
                                            let slot = idx as u8;
                                            let (r, resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                                            ui.painter().rect_filled(r, 3.0, pcol.egui_color());
                                            if self.online_color_slot == slot {
                                                ui.painter().rect_stroke(r, 3.0, Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
                                            }
                                            if resp.clicked() { self.online_color_slot = slot; }
                                        }
                                    });
                                    right.checkbox(&mut self.online_split_screen, "Local Split-Screen (2 Players on this PC)");
                                    right.add_space(8.0);

                                    right.label(RichText::new("HOST ONLINE ROOM").color(GOLD).strong().size(12.0));
                                    right.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new(format!("Code: {}", self.online_room_code)).color(GOLD).strong());
                                        if ui.small_button("Copy").clicked() {
                                            ui.ctx().copy_text(self.online_room_code.clone());
                                            self.online_status_notice = Some(format!("Copied {}", self.online_room_code));
                                        }
                                        if ui.small_button("New").clicked() {
                                            self.online_room_code = super::multiplayer::relay::generate_room_code();
                                        }
                                    });
                                    right.horizontal_wrapped(|ui| {
                                        ui.checkbox(&mut self.online_settings.public_lobby, "Public Lobby (List in Browser)");
                                    });
                                    if self.online_settings.public_lobby {
                                        right.add(
                                            egui::TextEdit::singleline(&mut self.online_settings.lobby_name)
                                                .hint_text(format!("Lobby Name ({}'s Lobby)", self.online_username))
                                                .desired_width(260.0)
                                                .char_limit(32),
                                        );
                                    }
                                    let selected_level = match self.online_game {
                                        Game::EpicMickey => Some(self.online_map_em1.clone()),
                                        Game::PowerOfTwo => Some(self.online_map_em2.clone()),
                                    };
                                    let host_btn = egui::Button::new(
                                        RichText::new(format!("Host {} Room & Launch", self.online_settings.game_mode.label()))
                                            .color(Color32::WHITE)
                                            .strong(),
                                    )
                                    .fill(Color32::from_rgb(36, 110, 210))
                                    .min_size(Vec2::new(260.0, 34.0));
                                    if right.add(host_btn).clicked() {
                                        if let Some(root) = self.mounts.root(self.online_game) {
                                            let room = self.online_room_code.clone();
                                            let rctx = right.ctx().clone();
                                            self.start_configured(
                                                &rctx, self.online_game, root, selected_level.clone(),
                                                None, Some(room), self.online_split_screen, self.online_campaign_slot as usize,
                                            );
                                        } else {
                                            self.page(Page::Mount(self.online_game));
                                        }
                                    }
                                    let solo_btn = egui::Button::new(
                                        RichText::new(format!(
                                            "Play {} Offline / Local Split-Screen",
                                            self.online_settings.game_mode.label()
                                        ))
                                        .color(PAPER),
                                    )
                                    .fill(Color32::from_rgb(30, 44, 62))
                                    .min_size(Vec2::new(260.0, 30.0));
                                    if right.add(solo_btn).clicked() {
                                        if let Some(root) = self.mounts.root(self.online_game) {
                                            let rctx = right.ctx().clone();
                                            self.start_configured(
                                                &rctx, self.online_game, root, selected_level.clone(),
                                                None, None, self.online_split_screen, self.online_campaign_slot as usize,
                                            );
                                        } else {
                                            self.page(Page::Mount(self.online_game));
                                        }
                                    }

                                    right.add_space(10.0);
                                    right.label(RichText::new("JOIN EXISTING ROOM").color(GOLD).strong().size(12.0));
                                    right.add(
                                        egui::TextEdit::singleline(&mut self.online_join_input)
                                            .hint_text("Room Code (BLOT-XXXX) or LAN IP:Port")
                                            .desired_width(260.0),
                                    );
                                    let join_btn = egui::Button::new(RichText::new("Join Room & Launch").color(PAPER).strong())
                                        .fill(Color32::from_rgb(40, 128, 86))
                                        .min_size(Vec2::new(260.0, 32.0));
                                    if right.add(join_btn).clicked() {
                                        let target = self.online_join_input.trim().to_owned();
                                        if target.is_empty() {
                                            self.shell_error = Some("Enter a Room Code or Host IP:Port to join.".into());
                                        } else if let Some(root) = self.mounts.root(self.online_game) {
                                            let rctx = right.ctx().clone();
                                            self.start_configured(
                                                &rctx, self.online_game, root, selected_level,
                                                Some(target), None, self.online_split_screen, self.online_campaign_slot as usize,
                                            );
                                        } else {
                                            self.page(Page::Mount(self.online_game));
                                        }
                                    }
                                    if let Some(note) = &self.online_status_notice {
                                        right.label(RichText::new(note).color(Color32::from_rgb(120, 235, 160)));
                                    }
                                });

                                // ── 3. BUILT-IN LIVE PUBLIC LOBBY BROWSER ──
                                ui.add_space(10.0);
                                self.online_lobby_browser.ensure_started();
                                let (public_lobbies, browser_status) = self.online_lobby_browser.snapshot();
                                let mut browser_join: Option<(String, Game)> = None;
                                egui::Frame::new()
                                    .fill(Color32::from_rgba_unmultiplied(16, 22, 34, 225))
                                    .stroke(Stroke::new(1.2, Color32::from_rgb(65, 118, 185)))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!("PUBLIC LOBBY BROWSER ({})", public_lobbies.len()))
                                                    .color(GOLD)
                                                    .strong()
                                                    .size(12.5),
                                            );
                                            ui.label(RichText::new(&browser_status).color(MUTED).size(11.5));
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if ui.small_button("Refresh").clicked() {
                                                    self.online_lobby_browser.refresh();
                                                }
                                            });
                                        });
                                        ui.add_space(4.0);
                                        if public_lobbies.is_empty() {
                                            ui.label(
                                                RichText::new("No public lobbies are active right now — host one above (Public Lobby is ON by default!).")
                                                    .color(MUTED)
                                                    .size(12.0),
                                            );
                                        } else {
                                            egui::ScrollArea::vertical().id_salt("launcher_lobby_browser").max_height(145.0).show(ui, |ui| {
                                                for l in &public_lobbies {
                                                    let is_em2 = l.game.contains('2');
                                                    let target_game = if is_em2 { Game::PowerOfTwo } else { Game::EpicMickey };
                                                    ui.horizontal(|ui| {
                                                        ui.label(RichText::new(&l.lobby_name).color(PAPER).strong());
                                                        ui.label(RichText::new(format!("[{}]", l.room_code)).color(GOLD).size(11.5));
                                                        ui.label(
                                                            RichText::new(if is_em2 { "EM2" } else { "EM1" })
                                                                .color(Color32::from_rgb(130, 215, 255))
                                                                .strong()
                                                                .size(11.5),
                                                        );
                                                        ui.label(RichText::new(&l.game_mode).color(Color32::from_rgb(120, 235, 165)).size(11.5));
                                                        ui.label(
                                                            RichText::new(format!("· {} · {}/{}", l.level_name, l.players, l.max_players))
                                                                .color(MUTED)
                                                                .size(11.5),
                                                        );
                                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            if ui.button("Join").clicked() {
                                                                browser_join = Some((l.room_code.clone(), target_game));
                                                            }
                                                        });
                                                    });
                                                }
                                            });
                                        }
                                    });
                                if let Some((code, target_game)) = browser_join {
                                    self.online_game = target_game;
                                    self.online_join_input = code.clone();
                                    if let Some(root) = self.mounts.root(target_game) {
                                        let lvl = match target_game {
                                            Game::EpicMickey => Some(self.online_map_em1.clone()),
                                            Game::PowerOfTwo => Some(self.online_map_em2.clone()),
                                        };
                                        let rctx = ui.ctx().clone();
                                        self.start_configured(
                                            &rctx, target_game, root, lvl,
                                            Some(code), None, self.online_split_screen, self.online_campaign_slot as usize,
                                        );
                                    } else {
                                        self.page(Page::Mount(target_game));
                                    }
                                }
                            });
                            ui.add_space(4.0);
                            if row(ui, width, "Back", hit(0)) { self.go_back(); }
                        }
                        Page::Library => {
                            heading(ui, "Manage games");
                            let steam_found = self.steam_found;
                            let location = |game, path: Option<PathBuf>| match path {
                                Some(path) if game == Game::PowerOfTwo && steam_found => {
                                    format!("Steam · {}", path.display())
                                }
                                Some(path) => path.display().to_string(),
                                None => format!("{} is not mounted", Game::title(game)),
                            };
                            ui.label(RichText::new(location(Game::EpicMickey, self.mounts.root(Game::EpicMickey))).color(MUTED));
                            if row(ui, width, "Set up Epic Mickey", hit(0)) { self.page(Page::Mount(Game::EpicMickey)); }
                            ui.label(RichText::new(location(Game::PowerOfTwo, self.mounts.root(Game::PowerOfTwo))).color(MUTED));
                            if row(ui, width, "Set up Epic Mickey 2", hit(1)) { self.page(Page::Mount(Game::PowerOfTwo)); }
                            if row(ui, width, "Find Epic Mickey 2 on Steam", hit(2)) {
                                if let Some(path) = steam_em2() {
                                    self.mount(Game::PowerOfTwo, &path);
                                    self.steam_found = true;
                                } else { self.shell_error = Some("Steam couldn’t locate Epic Mickey 2. Choose its installation folder manually.".into()); }
                            }
                            if row(ui, width, "Back", hit(3)) { self.go_back(); }
                        }
                        Page::Mount(game) => {
                            heading(ui, match game {
                                Game::EpicMickey => "Set up Epic Mickey",
                                Game::PowerOfTwo => "Set up Epic Mickey 2",
                            });
                            if game == Game::EpicMickey {
                                ui.label(RichText::new("Import your Wii disc image or mount an extracted game folder.").color(MUTED));
                                ui.label(RichText::new("ISO, RVZ, WBFS, WIA, CISO, GCZ, NFS or ZIP").color(MUTED).small());
                                if self.setup.busy() {
                                    self.setup.status(ui);
                                } else if row(ui, width, "Choose disc image", hit(0)) {
                                    self.setup.pick_image();
                                }
                            } else {
                                ui.label(RichText::new("Choose the PC installation folder containing DEM2.exe.").color(MUTED));
                            }
                            let offset = usize::from(game == Game::EpicMickey);
                            if browse != 0 && row(ui, width, "Browse folders", hit(offset)) {
                                if let Some(path) = crate::file_dialog::FileDialog::new().pick_folder() {
                                    self.mount(game, &path);
                                }
                            }
                            let path = ui.add(egui::TextEdit::singleline(&mut self.manual_path).id(path_id)
                                .hint_text("Game folder path").desired_width(width));
                            if row(ui, width, "Mount folder", hit(offset + browse))
                                || path.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                                if self.manual_path.trim().is_empty() {
                                    path.request_focus();
                                } else {
                                    let path = PathBuf::from(self.manual_path.trim());
                                    self.mount(game, &path);
                                }
                            }
                            if game == Game::EpicMickey && !self.setup.busy() { self.setup.status(ui); }
                            if row(ui, width, "Back", hit(offset + browse + 1)) { self.go_back(); }
                        }
                        Page::Campaigns => {
                            heading(ui, "Custom campaigns");
                            ui.label(RichText::new("Campaign support is planned for a future update.").color(MUTED));
                            if row(ui, width, "Back", hit(0)) { self.go_back(); }
                        }
                        Page::Em1Title => {
                            if let Some(root) = self.mounts.root(Game::EpicMickey) {
                                super::native_ui::set_em1_root(ui.ctx(), &root);
                            }
                            let rect = ui.ctx().content_rect();
                            if let Some(bg) = super::native_ui::load_em1_texture(
                                ui.ctx(),
                                "em1_title_bg",
                                &[
                                    "HUDElements/Extras_ConceptArt/ConceptArt_05_DBC_tex.nif_wii",
                                    "HUDElements/Extras_ConceptArt/ConceptArt_06_DBC_Hallway_tex.nif_wii",
                                ],
                            ) {
                                let bg_painter = ui.ctx().layer_painter(egui::LayerId::background()).with_clip_rect(rect);
                                let scale = (rect.width() / bg.size_vec2().x).max(rect.height() / bg.size_vec2().y);
                                bg_painter.image(
                                    bg.id(),
                                    egui::Rect::from_center_size(rect.center(), bg.size_vec2() * scale),
                                    egui::Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
                                    Color32::WHITE,
                                );
                                bg_painter.rect_filled(rect, 0., Color32::from_black_alpha(120));
                            }
                            let mickey_ink = super::native_ui::load_em1_texture(
                                ui.ctx(),
                                "em1_title_mickey_ink",
                                &["HUDElements/Flash/cooked/mainmenu_mickeylogo.tga.dds"],
                            );
                            let logo = super::native_ui::load_em1_texture(
                                ui.ctx(),
                                "em1_title_logo_nif",
                                &[
                                    "HUDElements/icons/FE_MainMenu_EM_Logo_ENG_tex.nif_wii",
                                    "HUDElements/Flash/cooked/fe_mainmenu_em_logo_eng.dds",
                                ],
                            );
                            if let Some(logo) = logo {
                                let logo_w = (width * 0.48).clamp(240.0, 360.0);
                                let aspect = logo.size_vec2().y / logo.size_vec2().x.max(1.0);
                                let (lrect, _) = ui.allocate_exact_size(Vec2::new(logo_w, logo_w * aspect + 24.0), Sense::hover());
                                if let Some(ink) = mickey_ink {
                                    let ink_sz = (logo_w * 0.62).min(210.0);
                                    let ink_rect = egui::Rect::from_center_size(
                                        lrect.center() + Vec2::new(0.0, -4.0),
                                        Vec2::splat(ink_sz),
                                    );
                                    ui.painter().image(
                                        ink.id(),
                                        ink_rect,
                                        egui::Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
                                        Color32::from_white_alpha(235),
                                    );
                                }
                                let word_rect = egui::Rect::from_center_size(lrect.center(), Vec2::new(logo_w, logo_w * aspect));
                                ui.painter().image(
                                    logo.id(),
                                    word_rect,
                                    egui::Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
                                    Color32::WHITE,
                                );
                            } else {
                                heading(ui, "Epic Mickey");
                            }
                            ui.add_space(18.);
                            if row(ui, width.min(420.), "New Game  ·  Dark Beauty Castle", hit(0)) {
                                if let Some(root) = self.mounts.root(Game::EpicMickey) {
                                    self.start(ui.ctx(), Game::EpicMickey, root, Some("Levels/DBC_Start_1st.Level".into()));
                                } else { self.page(Page::Mount(Game::EpicMickey)); }
                            }
                            if row(ui, width.min(420.), "Level Select", hit(1)) { self.em1_level_select(); }
                            if row(ui, width.min(420.), "Back to Blotworx", hit(2)) { self.go_back(); }
                        }
                        Page::Em1Levels => {
                            heading(ui, "Epic Mickey — Level select");
                            if ui.add(egui::TextEdit::singleline(&mut self.level_search).id(search_id)
                                .hint_text("Search levels")).changed() {
                                self.navigation.selected = 0;
                                ui.ctx().request_repaint();
                            }
                            if row(ui, width.min(500.), "Back", hit(0)) { self.go_back(); }
                            if matching_em1.is_empty() && self.shell_error.is_none() {
                                ui.label("No matching levels");
                            }
                            let mut chosen = None;
                            for (index, level_idx) in matching_em1.into_iter().enumerate() {
                                let label = self.em1_levels[level_idx].clone();
                                if row(ui, width.min(500.), &label, hit(index + 1)) {
                                    chosen = Some(label);
                                    break;
                                }
                            }
                            if let Some(level) = chosen {
                                if let Some(root) = self.mounts.root(Game::EpicMickey) {
                                    self.start(ui.ctx(), Game::EpicMickey, root, Some(level));
                                } else { self.page(Page::Mount(Game::EpicMickey)); }
                            }
                        }
                        Page::Em2Title => {
                            if let Some(texture) = &self.em2_art {
                                let rect = ui.ctx().content_rect();
                                let scale = (rect.width() / texture.size_vec2().x).max(rect.height() / texture.size_vec2().y);
                                ui.painter().image(texture.id(),
                                    egui::Rect::from_center_size(rect.center(), texture.size_vec2() * scale),
                                    egui::Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)), Color32::WHITE);
                                ui.painter().rect_filled(rect, 0., Color32::from_black_alpha(145));
                            }
                            ui.label(RichText::new("DISNEY").size(15.).strong().color(GOLD));
                            ui.label(RichText::new("EPIC MICKEY 2").size(48.).strong().color(PAPER));
                            ui.label(RichText::new("The Power of Two").size(22.).strong().color(CYAN));
                            ui.add_space(28.);
                            if row(ui, width.min(420.), "New Game  ·  Yen Sid's Lab", hit(0)) {
                                if let Some(root) = self.mounts.root(Game::PowerOfTwo) {
                                    self.start(ui.ctx(), Game::PowerOfTwo, root, Some("YensidsLab.HouseStart".into()));
                                } else { self.page(Page::Mount(Game::PowerOfTwo)); }
                            }
                            if row(ui, width.min(420.), "Level Select", hit(1)) { self.em2_level_select(); }
                            if row(ui, width.min(420.), "Back to Blotworx", hit(2)) { self.go_back(); }
                        }
                        Page::Em2Levels => {
                            heading(ui, "Level select");
                            if ui.add(egui::TextEdit::singleline(&mut self.level_search).id(search_id)
                                .hint_text("Search levels or starting points")).changed() {
                                self.navigation.selected = 0;
                                ui.ctx().request_repaint();
                            }
                            if row(ui, width.min(500.), "Back", hit(0)) { self.go_back(); }
                            if matching.is_empty() && self.shell_error.is_none() {
                                ui.label("No matching levels");
                            }
                            for (index, level) in matching.into_iter().enumerate() {
                                if row(ui, width.min(500.), &self.em2_levels[level].name, hit(index + 1)) {
                                    self.page(Page::Em2Starts(level));
                                    self.navigation.selected = 1;
                                    break;
                                }
                            }
                        }
                        Page::Em2Starts(level) => {
                            heading(ui, &self.em2_levels[level].name);
                            ui.label(RichText::new("Choose a starting point").color(MUTED));
                            if row(ui, width.min(500.), "Back to levels", hit(0)) { self.go_back(); }
                            let picked = self.em2_levels[level].starts.iter().enumerate().find_map(|(index, (name, target))|
                                row(ui, width.min(500.), name, hit(index + 1)).then(|| target.clone()));
                            if let Some(target) = picked {
                                if let Some(root) = self.mounts.root(Game::PowerOfTwo) {
                                    self.start(ui.ctx(), Game::PowerOfTwo, root, Some(target));
                                } else { self.page(Page::Mount(Game::PowerOfTwo)); }
                            }
                        }
                    }
                    if let Some(error) = &self.shell_error {
                        ui.colored_label(Color32::LIGHT_RED, error);
                    }
                    ui.add_space(14.);
                    ui.label(RichText::new("D-pad or stick to move   ·   A to select   ·   B to go back")
                        .size(13.).color(MUTED));
                    ui.add_space(18.);
                });
            });
        });
    }
}

impl eframe::App for Launcher {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let context = ui.ctx().clone();
        if self.session.is_some() {
            let buttons = input::poll().buttons;
            let chord = 0x0030;
            let pressed = buttons & chord == chord && self.navigation.buttons & chord != chord;
            self.navigation.buttons = buttons;
            let next = context.data_mut(|data| {
                let mut take = |id| {
                    let requested = data.get_temp::<bool>(id).unwrap_or(false);
                    data.remove::<bool>(id);
                    requested
                };
                let home = take(return_request());
                let em1_levels = take(em1_level_request());
                let levels = take(level_request());
                #[cfg(feature = "blotworx-ui-render")]
                if take(em2_title_request()) { return Some(Page::Em2Title); }
                if em1_levels { Some(Page::Em1Levels) }
                else if levels { Some(Page::Em2Levels) }
                else if home { Some(Page::Home) }
                else { None }
            });
            let next = if pressed || ui.input(|input| input.key_pressed(egui::Key::F8)) { Some(Page::Home) } else { next };
            if let Some(next) = next {
                if let Some(mut app) = self.session.take() { app.on_exit(self.gl.as_deref()); }
                context.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));
                context.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
                match next {
                    Page::Em1Levels => self.em1_level_select(),
                    Page::Em2Levels => self.em2_level_select(),
                    Page::Em2Title => {
                        #[cfg(feature = "blotworx-ui-render")]
                        { self.em2_stage = None; }
                        self.play(&context, Game::PowerOfTwo);
                    }
                    page => self.page(page),
                }
            } else if let Some(app) = self.session.as_mut() {
                app.ui(ui, frame);
                return;
            }
        }
        #[cfg(target_os = "emscripten")]
        while let Some(mounted) = crate::web_app::take_mounted_game() {
            let p = PathBuf::from(&mounted);
            if Game::EpicMickey.validate(&p).is_some() {
                self.mount(Game::EpicMickey, &p);
            } else if Game::PowerOfTwo.validate(&p).is_some() {
                self.mount(Game::PowerOfTwo, &p);
            }
        }
        if let Some(path) = self.setup.poll(ui, self.page == Page::Mount(Game::EpicMickey)) {
            self.mount(Game::EpicMickey, &path);
        }
        self.draw(ui);
        self.updater.show(&context);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(app) = self.session.as_mut() { app.on_exit(gl); }
    }
}

fn paint_background(ui: &egui::Ui) {
    let rect = ui.ctx().content_rect();
    let colors = [Color32::from_rgb(33, 47, 63), Color32::from_rgb(28, 23, 45), INK, INK];
    let positions = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let mut gradient = egui::Mesh::default();
    for (pos, color) in positions.into_iter().zip(colors) {
        gradient.colored_vertex(pos, color);
    }
    gradient.add_triangle(0, 1, 2);
    gradient.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(gradient));
    let center = rect.right_top() + egui::vec2(-rect.width() * 0.12, rect.height() * 0.27);
    for radius in [120., 179., 240., 310.] {
        ui.painter().circle_stroke(center, radius, Stroke::new(1., Color32::from_white_alpha(13)));
    }
}

fn brand(ui: &mut egui::Ui) {
    ui.label(RichText::new("BLOTWORX").size(48.).strong().color(PAPER));
    ui.label(RichText::new("ENGINE").size(14.).strong().color(GOLD));
}

fn heading(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(36.).strong().color(PAPER));
    ui.add_space(10.);
}

fn row(ui: &mut egui::Ui, width: f32, title: &str, focus: (bool, bool, bool)) -> bool {
    let background = if focus.0 { Color32::from_rgb(62, 52, 49) } else { Color32::from_rgb(29, 32, 46) };
    let button = egui::Button::new(RichText::new(title).size(17.).color(PAPER))
        .fill(background).corner_radius(7)
        .stroke(Stroke::new(1., if focus.0 { GOLD } else { Color32::from_white_alpha(26) }));
    let response = ui.add_sized([width, 47.], button);
    if focus.2 { response.scroll_to_me(None); }
    response.clicked() || focus.1
}

fn card(
    ui: &mut egui::Ui, width: f32, height: f32, title: &str, subtitle: &str,
    action: &str, accent: Color32, focus: (bool, bool, bool),
) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true,
        format!("{title} · {action}")));
    if focus.2 { response.scroll_to_me(None); }
    let active = focus.0 || response.hovered();
    let painter = ui.painter();
    painter.rect_filled(rect, 9, if active {
        Color32::from_rgb(42, 47, 60)
    } else { Color32::from_rgb(27, 31, 45) });
    painter.rect_stroke(rect, 9, Stroke::new(if active { 2. } else { 1. },
        if active { accent } else { Color32::from_white_alpha(32) }), egui::StrokeKind::Inside);
    let mark = painter.with_clip_rect(rect.shrink(5.));
    let origin = rect.right_bottom() - egui::vec2(65., 42.);
    for (i, weight) in [7., 19., 31.].into_iter().enumerate() {
        let shift = i as f32 * 18.;
        mark.line_segment([origin + egui::vec2(-31. + shift, 28.),
            origin + egui::vec2(63. + shift, -104.)],
            Stroke::new(weight, accent.gamma_multiply(0.16)));
    }
    let left = rect.left() + 22.;
    for (offset, text, size, color) in [(25., title, 27., PAPER), (65., subtitle, 16., MUTED),
        (112., action, 17., accent)] {
        painter.text(egui::pos2(left, rect.top() + offset), egui::Align2::LEFT_TOP,
            text, FontId::proportional(size), color);
    }
    response.clicked() || focus.1
}
