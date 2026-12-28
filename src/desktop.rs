use crate::{
    dashboard::{self, Command, Dashboard},
    hotkeys::Hotkeys,
    keyboard::{self, Action, CalibrationJob, Keyboard, Repeater, VrKeys, palette::Palette},
    overlay_surface::OverlaySurface,
    power,
    tray::Tray,
    widgets,
};
use eframe::egui::{
    self, Align, Button, FontData, FontDefinitions, FontFamily, Frame, Layout, Margin, RichText,
    ScrollArea, Stroke, Ui, ViewportBuilder,
};
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use vime::{
    brand,
    calibration::{self, Profile},
    i18n::{self, Lang, tr, tr_args},
    local_d1::{self, Download},
    misconversions,
    osc_query::Discovery,
    output,
    release_notes::{self, CURRENT_VERSION},
    settings::{
        D1Device, Destination, KeyboardTheme, MAX_TRANSLATION_DELAY_MS, MIN_TRANSLATION_DELAY_MS,
        Settings, TranslationTarget, TypoProvider, TypoSettings,
    },
    steamvr::{
        self, KeyFeedback, SteamVr, Surface,
        lifecycle::{Phase, Reconnect},
    },
    update::{self, Update},
};

const WIDE_LAYOUT: f32 = 640.;
const MAX_PAGE_WIDTH: f32 = 1080.;
const HIDDEN_PAINT_RETRY: Duration = Duration::from_millis(50);
const AUTO_LAUNCH_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const OSC_TYPING_TIMEOUT: Duration = Duration::from_secs(3);
const OSC_TYPING_REFRESH: Duration = Duration::from_secs(2);
const REOPEN_TIMEOUT: Duration = Duration::from_secs(60);
const REOPEN_INTERVAL: Duration = Duration::from_secs(1);

struct OscTyping {
    port: u16,
    until: Instant,
    refresh_at: Instant,
}

fn uses_osc_query(settings: &Settings) -> bool {
    settings.destination == Destination::Osc && settings.osc_query
}

fn start_osc_query(settings: &Settings, context: &egui::Context) -> Option<Discovery> {
    if !uses_osc_query(settings) {
        return None;
    }
    let context = context.clone();
    Discovery::start(move || context.request_repaint()).ok()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Welcome {
    Recommended,
    Chosen,
    Later,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Page {
    #[default]
    Keyboard,
    Connection,
    Translation,
    Typo,
    Update,
}

struct Reopen {
    deadline: Instant,
    next: Instant,
}

pub fn run(launch_from_steamvr: bool) -> eframe::Result {
    power::disable_throttling();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([980., 826.])
            .with_min_inner_size([480., 360.])
            .with_icon(brand::icon())
            .with_app_id("org.harukoto.vime"),
        renderer: eframe::Renderer::Glow,
        glow_options: egui_glow::GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        "ViME",
        options,
        Box::new(move |creation| Ok(Box::new(App::new(creation, launch_from_steamvr)?))),
    )
}

struct App {
    tray: Option<Tray>,
    directory: PathBuf,
    settings: Settings,
    draft: Settings,
    osc_query: Option<Discovery>,
    osc_typing: Option<OscTyping>,
    hotkeys: Option<Hotkeys>,
    keyboard: Keyboard,
    surfaces: Result<Surfaces, String>,
    vr: Option<SteamVr>,
    auto_connect: bool,
    reconnect: Reconnect,
    reopen: Option<Reopen>,
    release_notes_open: bool,
    steamvr_auto_launch: Option<(bool, Instant)>,
    page: Page,
    /// Shown until the first settings are saved.
    welcome: bool,
    dashboard: Dashboard,
    world_keys: Option<VrKeys>,
    pending_world_keys: Option<VrKeys>,
    last_world: Option<WorldFrame>,
    world_feedback: [KeyFeedback; 2],
    paint_requested: Option<Instant>,
    dashboard_visible: bool,
    dashboard_revision: Option<(u64, bool)>,
    draw_errors: [Option<String>; 2],
    steamvr_message: String,
    settings_message: String,
    settings_error: bool,
    update: Update,
    api_key_edits: HashMap<String, Option<String>>,
    api_key_before_url: Option<(TypoProvider, String)>,
    /// A translation API key being edited: `Some(None)` removes the saved key.
    translation_key_edit: Option<Option<String>>,
    model_download: Option<Download>,
    model_error: Option<std::io::Error>,
    misconversion_download: Option<misconversions::Download>,
    misconversion_error: Option<std::io::Error>,
    calibration_job: Option<(String, CalibrationJob)>,
    calibration_error: Option<(String, std::io::Error)>,
    calibration_attempts: HashMap<String, Instant>,
    calibration_check: Instant,
    /// Held-key repeat for the desktop window and the VR dashboard.
    repeaters: [Repeater; 2],
    world_repeaters: [Repeater; 2],
    /// The keyboard's theme button was pressed; applied in `logic`, which has
    /// the egui context.
    theme_toggle: bool,
}

const DESKTOP: usize = 0;
const DASHBOARD: usize = 1;

#[derive(PartialEq)]
struct WorldFrame {
    revision: u64,
    destination: Destination,
    theme: KeyboardTheme,
    feedback: [KeyFeedback; 2],
    caret_visible: bool,
}

struct Surfaces {
    keyboard: OverlaySurface,
    dashboard: OverlaySurface,
}

impl Surfaces {
    fn new(
        gl: Arc<eframe::glow::Context>,
        fonts: FontDefinitions,
        palette: &'static Palette,
    ) -> Result<Self, String> {
        // 1935 × 954 pixels at the keyboard's original 860 × 424 logical size.
        let keyboard =
            OverlaySurface::new(gl.clone(), fonts.clone(), palette, keyboard::SIZE, 2.25)?;
        match OverlaySurface::new(gl, fonts, palette, dashboard::SIZE, 1.0) {
            Ok(dashboard) => Ok(Self {
                keyboard,
                dashboard,
            }),
            Err(error) => {
                keyboard.destroy();
                Err(error)
            }
        }
    }
}

impl App {
    fn new(
        creation: &eframe::CreationContext<'_>,
        launch_from_steamvr: bool,
    ) -> std::io::Result<Self> {
        i18n::set_language(Lang::system());
        let directory = Settings::directory()?;
        let settings_existed = Settings::saved(&directory);
        let (settings, release_notes_open, mut settings_message) = match Settings::load(&directory)
        {
            Ok(mut settings) => {
                let open =
                    release_notes::on_launch(&mut settings, settings_existed, CURRENT_VERSION);
                (settings, open, String::new())
            }
            Err(error) => (
                Settings::default(),
                false,
                tr_args("設定を読み込めませんでした ({0})", &[&error.to_string()]),
            ),
        };
        i18n::set_language(settings.language);
        let tray = Tray::new(creation, launch_from_steamvr);
        let welcome = !settings_existed;
        let mut draft = settings.clone();
        if welcome {
            draft.typo = TypoSettings::recommended();
        }

        let fonts = windows_fonts();
        creation.egui_ctx.set_fonts(fonts.clone());
        Palette::install_system(&creation.egui_ctx);
        let palette = Palette::for_theme(settings.keyboard_theme);
        let surfaces = creation
            .gl
            .clone()
            .ok_or_else(|| tr("OpenGLを初期化できません").to_owned())
            .and_then(|gl| Surfaces::new(gl, fonts, palette));
        let hotkeys = match Hotkeys::new(creation.egui_ctx.clone()) {
            Ok(mut hotkeys) => {
                match hotkeys.prepare(&settings.hotkey) {
                    Ok(key) => hotkeys.activate(key),
                    Err(error) => settings_message = error,
                }
                Some(hotkeys)
            }
            Err(error) => {
                settings_message =
                    tr_args("Windowsショートカットを初期化できません ({0})", &[&error]);
                None
            }
        };
        let mut keyboard = Keyboard::new(creation.egui_ctx.clone());
        keyboard.configure_typo(&settings.typo, settings.report_typos, &directory);
        keyboard.configure_translation(&settings.translation);
        keyboard.configure_learning(settings.learn_words, &directory);
        let mut update = Update::default();
        if !cfg!(debug_assertions) {
            update.check(&creation.egui_ctx);
        }
        Ok(Self {
            tray,
            directory,
            draft,
            osc_query: start_osc_query(&settings, &creation.egui_ctx),
            osc_typing: None,
            settings,
            hotkeys,
            keyboard,
            surfaces,
            vr: None,
            auto_connect: true,
            reconnect: Reconnect::default(),
            reopen: None,
            release_notes_open,
            steamvr_auto_launch: None,
            page: Page::default(),
            welcome,
            dashboard: Dashboard::default(),
            world_keys: None,
            pending_world_keys: None,
            last_world: None,
            world_feedback: Default::default(),
            paint_requested: None,
            dashboard_visible: false,
            dashboard_revision: None,
            draw_errors: [None, None],
            steamvr_message: String::new(),
            settings_error: !settings_message.is_empty(),
            settings_message,
            update,
            api_key_edits: HashMap::new(),
            api_key_before_url: None,
            translation_key_edit: None,
            model_download: None,
            misconversion_download: None,
            misconversion_error: None,
            model_error: None,
            calibration_job: None,
            calibration_error: None,
            calibration_attempts: HashMap::new(),
            calibration_check: Instant::now(),
            repeaters: Default::default(),
            world_repeaters: Default::default(),
            theme_toggle: false,
        })
    }

    fn apply_settings(&mut self, context: &egui::Context) -> Result<(), String> {
        self.draft.hotkey = self.draft.hotkey.trim().to_owned();
        let mut proposed = self.draft.clone();
        if self.key_before_url(&proposed.typo).is_some() {
            let scope = editable_api_key_scope(&proposed.typo).ok_or_else(|| {
                tr("System OneのHTTPまたはHTTPS URLを入力してください").to_owned()
            })?;
            if !self.api_key_edits.contains_key(&scope) {
                self.apply_api_key_edit(&mut proposed.typo, &scope)
                    .map_err(|error| {
                        tr_args("APIキーを保護できませんでした ({0})", &[&error.to_string()])
                    })?;
            }
        }
        for scope in self.api_key_edits.keys() {
            self.apply_api_key_edit(&mut proposed.typo, scope)
                .map_err(|error| {
                    tr_args("APIキーを保護できませんでした ({0})", &[&error.to_string()])
                })?;
        }
        proposed.translation.url = proposed.translation.url.trim().to_owned();
        proposed.translation.model = proposed.translation.model.trim().to_owned();
        if let Some(edit) = &self.translation_key_edit {
            let scope = proposed
                .translation
                .api_key_scope()
                .ok_or_else(|| tr("翻訳先のAPI URLを入力してください").to_owned())?;
            let result = match edit {
                Some(key) => vime::credentials::protect(key.trim(), &scope).map(|protected| {
                    proposed
                        .translation
                        .protected_api_keys
                        .insert(scope, protected);
                }),
                None => {
                    proposed.translation.protected_api_keys.remove(&scope);
                    Ok(())
                }
            };
            result.map_err(|error| {
                tr_args("APIキーを保護できませんでした ({0})", &[&error.to_string()])
            })?;
        }
        let prepared = match self.hotkeys.as_ref() {
            Some(hotkeys) => Some(hotkeys.prepare(&self.draft.hotkey)?),
            None if self.settings.hotkey != self.draft.hotkey => {
                return Err(tr("Windowsショートカットを設定できません").into());
            }
            None => None,
        };
        if let Err(error) = proposed.save(&self.directory) {
            if let (Some(hotkeys), Some(key)) = (&self.hotkeys, prepared) {
                hotkeys.cancel(key);
            }
            return Err(tr_args("設定を保存できません ({0})", &[&error.to_string()]));
        }
        if let (Some(hotkeys), Some(key)) = (&mut self.hotkeys, prepared) {
            hotkeys.activate(key);
        }
        self.draft = proposed;
        self.api_key_edits.clear();
        self.api_key_before_url = None;
        self.translation_key_edit = None;
        let theme_changed = self.settings.keyboard_theme != self.draft.keyboard_theme;
        self.dashboard.redraw |= theme_changed;
        self.settings = self.draft.clone();
        if theme_changed {
            self.apply_theme(context);
        }
        if !uses_osc_query(&self.settings) {
            self.osc_query = None;
        } else if self.osc_query.is_none() {
            self.osc_query = start_osc_query(&self.settings, context);
        }
        self.calibration_check = Instant::now();
        self.keyboard.configure_typo(
            &self.settings.typo,
            self.settings.report_typos,
            &self.directory,
        );
        self.keyboard
            .configure_translation(&self.settings.translation);
        self.keyboard
            .configure_learning(self.settings.learn_words, &self.directory);
        self.dashboard.redraw = true;
        if let Some(vr) = &mut self.vr
            && let Err(error) = vr.set_width(self.settings.overlay_width)
        {
            self.steamvr_message = error;
        }
        Ok(())
    }

    fn apply_theme(&mut self, context: &egui::Context) {
        if let Ok(surfaces) = &self.surfaces {
            Palette::for_theme(self.settings.keyboard_theme).install(surfaces.dashboard.context());
        }
        context.request_repaint();
    }

    fn connect(&mut self, context: &egui::Context) {
        if let Err(error) = &self.surfaces {
            self.steamvr_message = error.clone();
            return;
        }
        let context = context.clone();
        match SteamVr::connect_with_wake(
            &self.directory,
            keyboard::SIZE,
            dashboard::SIZE,
            move || {
                context.request_repaint();
            },
        ) {
            Ok(vr) => {
                self.steamvr_message.clear();
                self.dashboard.reset();
                self.vr = Some(vr);
                if self.reconnect.connected() {
                    let now = Instant::now();
                    self.reopen = Some(Reopen {
                        deadline: now + REOPEN_TIMEOUT,
                        next: now,
                    });
                }
            }
            Err(error) => {
                self.steamvr_message = error;
                self.reconnect.failed(Instant::now());
            }
        }
    }

    fn poll_reconnect(&mut self, context: &egui::Context) {
        let now = Instant::now();
        if self.vr.is_none() && self.reconnect.poll(now, steamvr::server_running) {
            self.connect(context);
            context.request_repaint();
        }
        if let Some(wait) = self.reconnect.wait(now) {
            context.request_repaint_after(wait);
        }
        let Some(reopen) = &mut self.reopen else {
            return;
        };
        if now >= reopen.deadline || self.vr.as_ref().is_none_or(SteamVr::visible) {
            self.reopen = None;
            return;
        }
        if now >= reopen.next {
            reopen.next = now + REOPEN_INTERVAL;
            self.toggle();
            self.steamvr_message.clear();
        }
        context.request_repaint_after(REOPEN_INTERVAL);
    }

    fn toggle(&mut self) {
        let Some(vr) = &mut self.vr else {
            self.steamvr_message = tr("先にSteamVRに接続してください").into();
            return;
        };
        let new_visibility = !vr.visible();
        let result = if new_visibility {
            vr.position(self.settings.overlay_width)
        } else {
            vr.hide()
        };
        self.steamvr_message = result.err().unwrap_or_default();
        if let Ok(surfaces) = &mut self.surfaces {
            surfaces.keyboard.reset();
        }
        self.world_keys = None;
        self.pending_world_keys = None;
        self.last_world = None;
        self.world_feedback = Default::default();
        self.draw_errors[0] = None;
        self.world_repeaters = Default::default();
        if !new_visibility {
            self.set_osc_typing(None);
        }
    }

    fn disconnect(&mut self) {
        self.set_osc_typing(None);
        self.vr = None;
        self.reopen = None;
        self.steamvr_auto_launch = None;
        self.world_keys = None;
        self.pending_world_keys = None;
        self.last_world = None;
        self.world_feedback = Default::default();
        self.dashboard.reset();
        self.world_repeaters = Default::default();
        self.repeaters[DASHBOARD].release();
        self.dashboard_visible = false;
        self.paint_requested = None;
        self.draw_errors = [None, None];
        if let Ok(surfaces) = &mut self.surfaces {
            surfaces.keyboard.reset();
            surfaces.dashboard.reset();
        }
    }

    fn save_draft(&mut self, context: &egui::Context) {
        match self.apply_settings(context) {
            Ok(()) => {
                self.settings_error = false;
                self.settings_message = tr("設定を保存しました").into();
            }
            Err(error) => {
                self.settings_error = true;
                self.settings_message = error;
            }
        }
        self.dashboard.redraw = true;
    }

    /// Switches the language the keyboard translates to and remembers it.
    fn cycle_translation_target(&mut self) {
        let target = self.settings.translation.target.next();
        self.settings.translation.target = target;
        self.draft.translation.target = target;
        if let Err(error) = self.settings.save(&self.directory) {
            self.keyboard
                .status(tr_args("設定を保存できません ({0})", &[&error.to_string()]));
        }
        self.keyboard
            .configure_translation(&self.settings.translation);
    }

    fn osc_port(&self) -> u16 {
        self.osc_query
            .as_ref()
            .and_then(Discovery::port)
            .unwrap_or(self.settings.osc_port)
    }

    fn osc_typing_enabled(&self) -> bool {
        self.settings.destination == Destination::Osc && self.settings.osc_typing
    }

    fn set_osc_typing(&mut self, until: Option<Instant>) {
        let port = self.osc_port();
        let until = until.filter(|_| self.osc_typing_enabled());
        if let Some(previous) = &self.osc_typing
            && (until.is_none() || previous.port != port)
        {
            let _ = output::send_osc_typing(previous.port, false);
            self.osc_typing = None;
        }
        let Some(until) = until else { return };
        let now = Instant::now();
        match &mut self.osc_typing {
            Some(typing) => {
                typing.until = until;
                if now >= typing.refresh_at {
                    let _ = output::send_osc_typing(port, true);
                    typing.refresh_at = now + OSC_TYPING_REFRESH;
                }
            }
            None => {
                if output::send_osc_typing(port, true).is_ok() {
                    self.osc_typing = Some(OscTyping {
                        port,
                        until,
                        refresh_at: now + OSC_TYPING_REFRESH,
                    });
                }
            }
        }
    }

    fn poll_osc_typing(&mut self, context: &egui::Context, now: Instant) {
        if let Some(until) = self.osc_typing.as_ref().map(|typing| typing.until) {
            self.set_osc_typing((until > now).then_some(until));
            if let Some(typing) = &self.osc_typing {
                let next = typing.until.min(typing.refresh_at);
                context.request_repaint_after(next.saturating_duration_since(now));
            }
        }
    }

    fn keyboard_action(&mut self, action: Action) {
        let before = self
            .osc_typing_enabled()
            .then(|| self.keyboard.composer.text());
        if !matches!(action, Action::MoveCaret(_)) {
            keyboard::play_click();
        }
        match action {
            Action::Close => {
                self.set_osc_typing(None);
                if self.vr.as_ref().is_some_and(SteamVr::visible) {
                    self.toggle();
                }
            }
            Action::Copy => {
                let text = self.keyboard.composer.text();
                if !text.is_empty() {
                    let message = match arboard::Clipboard::new()
                        .and_then(|mut clipboard| clipboard.set_text(text))
                    {
                        Ok(()) => tr("クリップボードにコピーしました"),
                        Err(_) => tr("クリップボードにコピーできませんでした"),
                    };
                    self.keyboard.status(message);
                }
            }
            Action::Paste => {
                let message = match arboard::Clipboard::new()
                    .and_then(|mut clipboard| clipboard.get_text())
                {
                    Ok(text) => match self.keyboard.paste(&text) {
                        Ok(()) => tr("貼り付けました"),
                        Err(message) => message,
                    },
                    Err(arboard::Error::ContentNotAvailable) => {
                        tr("クリップボードに貼り付け可能なテキストがありません")
                    }
                    Err(_) => tr("クリップボードを読み取れませんでした"),
                };
                self.keyboard.status(message);
            }
            Action::Enter if self.keyboard.composer.has_preedit() => {
                self.keyboard.apply(Action::Commit)
            }
            Action::Enter | Action::Send => {
                self.keyboard.finish_typo_edit();
                let text = self.keyboard.composer.text();
                let sent = match self.settings.destination {
                    Destination::Osc => {
                        output::send_osc(&text, self.osc_port(), self.settings.osc_notify)
                            .map(|_| tr("OSCパケットを送信しました"))
                    }
                    Destination::SteamVrInput => output::send_scene_input(
                        self.vr.as_ref().map_or(0, SteamVr::scene_pid),
                        &text,
                    )
                    .map(|_| tr("入力イベントを送信しました")),
                };
                match sent {
                    Ok(message) => {
                        self.keyboard.clear();
                        self.keyboard.status(message);
                    }
                    Err(error) => self.keyboard.status(error.to_string()),
                }
            }
            Action::ToggleTheme => self.theme_toggle = true,
            Action::CycleTranslationTarget => self.cycle_translation_target(),
            action => self.keyboard.apply(action),
        }
        if let Some(before) = before {
            let after = self.keyboard.composer.text();
            if before != after {
                self.set_osc_typing(
                    (!after.is_empty()).then(|| Instant::now() + OSC_TYPING_TIMEOUT),
                );
            }
        }
    }

    /// Switches the theme from the keyboard's button and saves it right away,
    /// without touching other unsaved edits in the draft.
    fn toggle_theme(&mut self, context: &egui::Context) {
        let mut saved = self.settings.clone();
        saved.keyboard_theme = saved.keyboard_theme.toggled();
        if let Err(error) = saved.save(&self.directory) {
            self.settings_error = true;
            self.settings_message = tr_args("設定を保存できません ({0})", &[&error.to_string()]);
            self.dashboard.redraw = true;
            return;
        }
        self.settings.keyboard_theme = saved.keyboard_theme;
        self.draft.keyboard_theme = saved.keyboard_theme;
        self.dashboard.redraw = true;
        self.apply_theme(context);
    }

    fn world_frame(&self, caret_visible: bool) -> WorldFrame {
        WorldFrame {
            revision: self.keyboard.revision,
            destination: self.settings.destination,
            theme: self.settings.keyboard_theme,
            feedback: self.world_feedback,
            caret_visible,
        }
    }

    fn paint_overlay(&mut self, context: &egui::Context) {
        let now = Instant::now();
        let (caret_visible, _) = self.keyboard.caret_blink(now);
        let frame = self.world_frame(caret_visible);
        let (Some(vr), Ok(surfaces)) = (&mut self.vr, &mut self.surfaces) else {
            return;
        };
        if vr.visible() && surfaces.keyboard.can_present(now) {
            if self.last_world.as_ref() != Some(&frame) {
                self.pending_world_keys = Some(surfaces.keyboard.render(Vec::new(), |ui| {
                    keyboard::show_vr(
                        ui,
                        &self.keyboard,
                        frame.destination,
                        frame.theme,
                        frame.feedback,
                        frame.caret_visible,
                    )
                }));
                self.last_world = Some(frame);
            }
            if let Some(result) = surfaces
                .keyboard
                .present(|texture| vr.present(Surface::Keyboard, texture))
            {
                if result.is_ok()
                    && let Some(keys) = self.pending_world_keys.take()
                {
                    vr.set_keyboard_targets(keys.targets());
                    self.world_keys = Some(keys);
                }
                self.draw_errors[0] = result.err();
            }
        }

        let mut command = None;
        let revision = Some((self.keyboard.revision, caret_visible));
        let dashboard_rendered = surfaces.dashboard.can_present(now)
            && (self.dashboard.redraw
                || (self.dashboard.active && self.dashboard_revision != revision));
        if dashboard_rendered {
            self.dashboard.redraw = false;
            self.dashboard_revision = revision;
            let events = self.dashboard.take_events();
            command = surfaces.dashboard.render(events, |ui| {
                self.dashboard.show(
                    ui,
                    &self.keyboard,
                    &self.settings,
                    &mut self.draft,
                    (
                        &self.settings_message,
                        &self.update,
                        self.osc_query.as_ref().and_then(Discovery::port),
                    ),
                    caret_visible,
                )
            });
        }
        if let Some(result) = surfaces
            .dashboard
            .present(|texture| vr.present(Surface::Dashboard, texture))
        {
            self.draw_errors[1] = result.err();
        }

        let click = match command {
            Some(Command::Keyboard(action)) => Some(action),
            Some(Command::OpenBindings) => {
                self.settings_message = vr.open_bindings(false).err().unwrap_or_default();
                self.dashboard.redraw = true;
                None
            }
            Some(Command::SaveSettings) => {
                self.save_draft(context);
                None
            }
            Some(Command::Update(action)) => {
                self.update_action(action, context);
                None
            }
            None => None,
        };
        if dashboard_rendered {
            let held = self.dashboard.held_key().cloned();
            self.pointer_repeats(DASHBOARD, click, held);
        }
    }

    fn overlay_paint_delay(&self, now: Instant) -> Option<Duration> {
        let (Some(vr), Ok(surfaces)) = (&self.vr, &self.surfaces) else {
            return None;
        };
        let (caret_visible, _) = self.keyboard.caret_blink(now);
        let revision = self.keyboard.revision;
        let keyboard_changed = vr.visible()
            && (self.last_world.as_ref() != Some(&self.world_frame(caret_visible))
                || self.draw_errors[0].is_some());
        let dashboard_changed = self.dashboard.redraw
            || self.draw_errors[1].is_some()
            || (self.dashboard.active
                && self.dashboard_revision != Some((revision, caret_visible)));
        [
            keyboard_changed.then(|| surfaces.keyboard.present_delay(now)),
            dashboard_changed.then(|| surfaces.dashboard.present_delay(now)),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn schedule_vr_deadlines(&self, context: &egui::Context, now: Instant) {
        let keyboard_visible = self.vr.as_ref().is_some_and(SteamVr::visible);
        if keyboard_visible || self.dashboard.active {
            context.request_repaint_after(self.keyboard.caret_blink(now).1);
        }
        let dashboard_repeat = self.dashboard.held_key().is_some();
        let repeaters = self
            .world_repeaters
            .iter()
            .chain(dashboard_repeat.then_some(&self.repeaters[DASHBOARD]));
        if let Some(wait) = repeaters.filter_map(|repeater| repeater.wait(now)).min() {
            context.request_repaint_after(wait);
        }
    }

    fn world_key_presses(&mut self, presses: [Option<[f32; 2]>; 2]) {
        let Some(keys) = &self.world_keys else {
            return;
        };
        let actions = presses.map(|point| point.and_then(|point| keys.action_at(point)));
        let mut entered = false;
        for (hand, action) in actions.into_iter().enumerate() {
            let Some(action) = action else { continue };
            if matches!(action, Action::Enter | Action::Send)
                && std::mem::replace(&mut entered, true)
            {
                continue;
            }
            let close = matches!(action, Action::Close);
            if action.repeats() {
                self.world_repeaters[hand].begin(&action, Instant::now());
            }
            self.keyboard_action(action);
            if close {
                break;
            }
        }
    }

    /// Applies the keys that repeat while a VR controller holds them.
    fn world_key_repeats(&mut self, buttons_down: [bool; 2]) {
        let now = Instant::now();
        for (hand, down) in buttons_down.into_iter().enumerate() {
            if let Some(action) = self.world_repeaters[hand].repeat_while(down, now) {
                self.keyboard_action(action);
            }
        }
    }

    /// Applies a click from `source` unless its press already acted through the
    /// repeater, then applies the key repeats of a held pointer.
    /// Returns whether any key was applied.
    fn pointer_repeats(
        &mut self,
        source: usize,
        click: Option<Action>,
        held: Option<Action>,
    ) -> bool {
        let repeater = &mut self.repeaters[source];
        let click = click.filter(|action| !(action.repeats() && repeater.holding(action)));
        let repeated = repeater.tick(held.as_ref(), Instant::now());
        let mut acted = false;
        for action in click.into_iter().chain(repeated) {
            self.keyboard_action(action);
            acted = true;
        }
        acted
    }

    fn page(&mut self, ui: &mut Ui) {
        ui.style_mut().spacing.interact_size.y = 32.;
        ui.horizontal(|ui| {
            brand::wordmark(ui, 24.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                egui::ComboBox::from_id_salt("desktop_language")
                    .selected_text(self.draft.language.name())
                    .show_ui(ui, |ui| {
                        for option in Lang::ALL {
                            ui.selectable_value(&mut self.draft.language, option, option.name());
                        }
                    })
                    .response
                    .on_hover_text(tr("言語"));
            });
        });
        ui.label(
            RichText::new(tr("SteamVR向けIMEキーボード"))
                .size(13.)
                .weak(),
        );
        ui.add_space(16.);
        if self.welcome {
            self.welcome_panel(ui);
            return;
        }
        self.steamvr_panel(ui);
        ui.add_space(20.);
        ui.horizontal_wrapped(|ui| {
            for (page, label) in [
                (Page::Keyboard, tr("キーボード")),
                (Page::Connection, tr("接続と表示")),
                (Page::Translation, tr("翻訳")),
                (Page::Typo, tr("誤字修正")),
                (Page::Update, tr("アップデート")),
            ] {
                dashboard::choice(ui, &mut self.page, page, label);
            }
        });
        ui.add_space(12.);
        if self.page == Page::Keyboard {
            self.keyboard_page(ui);
            return;
        }
        let before = self.draft.clone();
        self.settings_page(ui);
        self.dashboard.redraw |= self.draft != before;
    }

    fn keyboard_page(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let title = RichText::new(tr("キーボードプレビュー")).size(15.).strong();
        let destination = RichText::new(self.settings.destination.label())
            .size(13.)
            .weak();
        if width >= WIDE_LAYOUT {
            ui.horizontal(|ui| {
                ui.label(title);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(destination);
                });
            });
        } else {
            ui.label(title);
            ui.label(destination);
        }
        ui.add_space(8.);
        let interaction = keyboard::show(
            ui,
            &self.keyboard,
            width,
            self.settings.destination,
            self.settings.keyboard_theme,
            self.keyboard.caret_blink(Instant::now()).0,
        );
        if self.pointer_repeats(DESKTOP, interaction.action, interaction.held) {
            ui.ctx().request_repaint();
        }
        if let Some(wait) = self.repeaters[DESKTOP].wait(Instant::now()) {
            ui.ctx().request_repaint_after(wait);
        }
        ui.add_space(8.);
        let hint = tr("VRでは右スティック押し込みで開閉し、左右のトリガーでキーを選びます。");
        ui.label(RichText::new(hint).weak());
    }

    fn start_model_download(&mut self, context: &egui::Context, device: D1Device) {
        let context = context.clone();
        self.model_error = None;
        match Download::start(self.directory.clone(), device, move || {
            context.request_repaint()
        }) {
            Ok(download) => self.model_download = Some(download),
            Err(error) => self.model_error = Some(error),
        }
    }

    fn start_misconversion_download(&mut self, context: &egui::Context) {
        let context = context.clone();
        self.misconversion_error = None;
        match misconversions::Download::start(self.directory.clone(), move || {
            context.request_repaint()
        }) {
            Ok(download) => self.misconversion_download = Some(download),
            Err(error) => self.misconversion_error = Some(error),
        }
    }

    fn welcome_panel(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.label(RichText::new(tr("ViMEへようこそ")).size(22.).strong());
            ui.add_space(5.);
            ui.label(tr(
                "はじめに誤字修正を設定します。あとから設定画面でいつでも変えられます。",
            ));
            ui.add_space(10.);
            self.typo_report_settings(ui);
            ui.add_space(10.);
            let recommended = TypoSettings::recommended();
            let bytes = local_d1::required_bytes(&self.directory, recommended.d1_device)
                + if misconversions::installed(&self.directory) {
                    0
                } else {
                    misconversions::DATA_BYTES
                };
            if ui
                .add(primary(ui, tr("おすすめ設定で始める")).min_size(egui::vec2(220., 34.)))
                .clicked()
            {
                self.finish_welcome(Welcome::Recommended, ui.ctx());
            }
            ui.label(
                RichText::new(tr_args(
                    "d1-2B（ローカル・CUDA）と日本語の誤変換データを取得して始めます（約{0} GB）",
                    &[&format!("{:.1}", bytes as f64 / 1_000_000_000.)],
                ))
                .small()
                .weak(),
            );
            ui.add_space(10.);
            ui.separator();
            ui.add_space(10.);
            ui.label(RichText::new(tr("または、自分で選ぶ")).weak());
            ui.add_space(4.);
            self.typo_settings(ui);
            ui.add_space(10.);
            ui.label(
                RichText::new(tr(
                    "ダウンロードは完了を待たずに先へ進めます。進み具合は設定画面に表示されます",
                ))
                .small()
                .weak(),
            );
            ui.add_space(5.);
            if self.settings_error {
                ui.label(
                    RichText::new(&self.settings_message)
                        .small()
                        .color(ui.visuals().error_fg_color),
                );
                // Another app may hold the shortcut, and Settings is out of reach here.
                ui.label(tr("Windows開閉ショートカット"));
                ui.add(
                    widgets::text_input(&mut self.draft.hotkey)
                        .hint_text("Ctrl+Shift+F8")
                        .desired_width(200.),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("この内容で始める")).clicked() {
                    self.finish_welcome(Welcome::Chosen, ui.ctx());
                }
                if ui.button(tr("あとで設定する")).clicked() {
                    self.finish_welcome(Welcome::Later, ui.ctx());
                }
            });
        });
    }

    /// Saves what the welcome page chose. The recommended setup also starts
    /// every download it needs, so nothing is left to do in Settings.
    fn finish_welcome(&mut self, choice: Welcome, context: &egui::Context) {
        match choice {
            Welcome::Recommended => self.draft.typo = TypoSettings::recommended(),
            Welcome::Later => self.draft.typo = TypoSettings::default(),
            Welcome::Chosen => {}
        }
        match self.apply_settings(context) {
            Ok(()) => {
                self.welcome = false;
                self.settings_error = false;
                self.settings_message.clear();
                if choice == Welcome::Recommended {
                    let device = self.settings.typo.d1_device;
                    if !local_d1::installed(&self.directory, device) {
                        self.start_model_download(context, device);
                    }
                    if !misconversions::installed(&self.directory) {
                        self.start_misconversion_download(context);
                    }
                }
            }
            Err(error) => {
                self.settings_error = true;
                self.settings_message = error;
            }
        }
        self.dashboard.redraw = true;
    }
    fn steamvr_panel(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            if ui.available_width() >= WIDE_LAYOUT {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| self.steamvr_status(ui));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.steamvr_actions(ui);
                    });
                });
            } else {
                self.steamvr_status(ui);
                ui.add_space(8.);
                self.steamvr_actions(ui);
            }
            if !self.steamvr_message.is_empty() {
                ui.label(RichText::new(&self.steamvr_message).color(ui.visuals().error_fg_color));
            }
            for error in self.draw_errors.iter().flatten() {
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
        });
    }

    fn steamvr_status(&self, ui: &mut Ui) {
        ui.label(RichText::new("SteamVR").size(15.).strong());
        let palette = Palette::of(ui.ctx());
        let (status, color) = match (&self.vr, self.reconnect.phase()) {
            (Some(vr), _) if vr.visible() => (tr("接続済み · キーボード表示中"), palette.success),
            (Some(_), _) => (tr("接続済み"), palette.success),
            (
                None,
                Phase::Waiting {
                    awaiting_exit: true,
                },
            ) => (tr("SteamVRの終了を待っています"), palette.warning_ink),
            (None, Phase::Waiting { .. }) => (
                tr("SteamVRの起動を待っています。起動すると自動で再接続します"),
                palette.warning_ink,
            ),
            (None, Phase::TearingDown { .. } | Phase::Connecting) => {
                (tr("SteamVRに再接続しています"), palette.warning_ink)
            }
            (None, _) => (tr("未接続"), palette.secondary),
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(8., 8.), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 4., color);
            ui.add(egui::Label::new(RichText::new(status).color(color)).wrap());
        });
    }

    fn steamvr_actions(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(vr) = &self.vr {
                let toggle = if vr.visible() {
                    tr("キーボードを閉じる")
                } else {
                    tr("キーボードを開く")
                };
                let toggle_clicked = ui.add(primary(ui, toggle)).clicked();
                if ui.button(tr("VRの割り当てを編集")).clicked() {
                    self.steamvr_message = vr.open_bindings(true).err().unwrap_or_default();
                }
                if ui.button(tr("切断")).clicked() {
                    self.reconnect.disconnect();
                    self.disconnect();
                    self.steamvr_message.clear();
                } else if toggle_clicked {
                    self.toggle();
                }
            } else {
                if ui.add(primary(ui, tr("SteamVRに接続"))).clicked() {
                    self.connect(ui.ctx());
                }
                if matches!(self.reconnect.phase(), Phase::Waiting { .. })
                    && ui.button(tr("自動再接続を停止")).clicked()
                {
                    self.reconnect.disconnect();
                    self.steamvr_message.clear();
                }
            }
        });
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        match self.page {
            Page::Keyboard => return,
            Page::Connection => {
                if ui.available_width() >= WIDE_LAYOUT {
                    ui.columns_const(|[destination, controls]| {
                        section(destination, tr("送信先"), |ui| {
                            self.destination_settings(ui)
                        });
                        section(controls, tr("VRキーボード"), |ui| {
                            self.control_settings(ui)
                        });
                    });
                } else {
                    section(ui, tr("送信先"), |ui| self.destination_settings(ui));
                    ui.add_space(20.);
                    section(ui, tr("VRキーボード"), |ui| self.control_settings(ui));
                }
            }
            Page::Translation => section(ui, tr("翻訳"), |ui| self.translation_settings(ui)),
            Page::Typo => {
                section(ui, tr("誤字修正"), |ui| {
                    self.typo_settings(ui);
                    ui.add_space(12.);
                    self.typo_report_settings(ui);
                });
                ui.add_space(20.);
                section(ui, tr("学習・予測変換"), |ui| {
                    self.learning_settings(ui)
                });
            }
            Page::Update => card(ui, |ui| {
                if let Some(action) = self.update.show(ui) {
                    self.update_action(action, ui.ctx());
                }
            }),
        }
        ui.add_space(20.);
        self.save_bar(ui);
    }

    fn save_bar(&mut self, ui: &mut Ui) {
        if !self.settings_message.is_empty() {
            let message = RichText::new(&self.settings_message);
            ui.label(if self.settings_error {
                message.color(ui.visuals().error_fg_color)
            } else {
                message.weak()
            });
        }
        let changed = self.draft != self.settings
            || !self.api_key_edits.is_empty()
            || self.api_key_before_url.is_some()
            || self.translation_key_edit.is_some();
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            let button = if changed {
                primary(ui, tr("設定を保存"))
            } else {
                Button::new(tr("設定を保存"))
            };
            if ui.add_enabled(changed, button).clicked() {
                self.save_draft(ui.ctx());
            }
        });
    }

    fn update_action(&mut self, action: update::Action, context: &egui::Context) {
        match action {
            update::Action::Check => self.update.check(context),
            update::Action::Restart => self.update.restart(context),
        }
        self.dashboard.redraw = true;
    }

    fn destination_settings(&mut self, ui: &mut Ui) {
        dashboard::destination_options(ui, &mut self.draft.destination);
        let hint = if self.draft.destination == Destination::Osc {
            dashboard::osc_query_option(
                ui,
                &mut self.draft,
                self.osc_query.as_ref().and_then(Discovery::port),
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(dashboard::osc_port_label(&self.draft));
                widgets::number_field(
                    ui,
                    egui::DragValue::new(&mut self.draft.osc_port).range(1..=65535),
                );
                widgets::checkbox(ui, &mut self.draft.osc_notify, tr("チャット通知音"));
            });
            widgets::checkbox(
                ui,
                &mut self.draft.osc_typing,
                tr("入力中状態をVRChatに送信"),
            );
            tr("VRChat側でOSCを有効にしてください")
        } else {
            tr("VRアプリの入力欄を開き、Windowsで前面にします")
        };
        ui.label(RichText::new(hint).size(12.).weak());
    }

    fn control_settings(&mut self, ui: &mut Ui) {
        ui.label(tr("Windows開閉ショートカット"));
        ui.add(
            widgets::text_input(&mut self.draft.hotkey)
                .hint_text("Ctrl+Shift+F8")
                .desired_width(200.),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("キーボード幅"));
            ui.add(widgets::Slider::new(&mut self.draft.overlay_width, 0.65..=1.65).suffix(" m"));
        });
        dashboard::keyboard_theme_options(ui, &mut self.draft.keyboard_theme);
    }

    fn translation_settings(&mut self, ui: &mut Ui) {
        let translation = &mut self.draft.translation;
        widgets::checkbox(
            ui,
            &mut translation.enabled,
            tr("入力欄の上に翻訳を表示する"),
        );
        if !translation.enabled {
            return;
        }
        ui.label(tr("OpenAI互換APIのURL"));
        ui.add(system_one_field(&mut translation.url).hint_text("http://127.0.0.1:1234/v1"));
        ui.label(tr("モデル名（任意）"));
        ui.add(system_one_field(&mut translation.model));
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("翻訳先"));
            egui::ComboBox::from_id_salt("translation_target")
                .selected_text(translation.target.label())
                .show_ui(ui, |ui| {
                    for target in TranslationTarget::ALL {
                        ui.selectable_value(&mut translation.target, target, target.label());
                    }
                });
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("入力が止まってから翻訳するまで"));
            ui.add(
                widgets::Slider::new(
                    &mut translation.delay_ms,
                    MIN_TRANSLATION_DELAY_MS..=MAX_TRANSLATION_DELAY_MS,
                )
                .suffix(" ms"),
            );
        });

        let scope = translation.api_key_scope();
        let saved = scope
            .as_ref()
            .is_some_and(|scope| translation.protected_api_keys.contains_key(scope));
        let removed = matches!(self.translation_key_edit, Some(None));
        let mut text = self
            .translation_key_edit
            .clone()
            .flatten()
            .unwrap_or_default();
        ui.label(tr("APIキー（任意）"));
        let placeholder = if saved && !removed {
            tr("保存済み（変更する場合は入力）")
        } else {
            tr("APIキーを入力")
        };
        if ui
            .add(api_key_input(&mut text, placeholder).id_salt("translation_api_key"))
            .changed()
        {
            self.translation_key_edit = (!text.trim().is_empty()).then_some(Some(text));
        }
        if saved && !removed && ui.small_button(tr("保存済みのキーを削除")).clicked() {
            self.translation_key_edit = Some(None);
        }
        ui.label(
            RichText::new(tr(
                "入力したテキストの全文が設定先へ送信されます。翻訳元の言語は自動で判定されます。",
            ))
            .small(),
        );
    }

    /// Whether chosen words are learned for predictions, and the way to forget them.
    fn learning_settings(&mut self, ui: &mut Ui) {
        widgets::checkbox(
            ui,
            &mut self.draft.learn_words,
            tr("選んだ語を学習して、変換候補と予測に使う"),
        );
        ui.label(
            RichText::new(tr("学習した語は、このPCにだけ保存されます"))
                .small()
                .weak(),
        );
        let count = self.keyboard.learned_count();
        if ui
            .add_enabled(
                count > 0,
                Button::new(tr_args(
                    "学習した語をすべて削除（{0}件）",
                    &[&count.to_string()],
                )),
            )
            .clicked()
            && let Err(error) = self.keyboard.forget_learned()
        {
            self.settings_error = true;
            self.settings_message = tr_args(
                "学習した語を削除できませんでした ({0})",
                &[&error.to_string()],
            );
        }
    }

    fn typo_report_settings(&mut self, ui: &mut Ui) {
        widgets::checkbox(
            ui,
            &mut self.draft.report_typos,
            tr("誤字・誤変換の報告を許可する"),
        );
        let notice = tr(
            "打ち直しが誤字や誤変換の修正と判定されると、修正前後の語、入力言語、アプリのバージョンがViMEの運営者に自動送信され、変換精度の分析と改善に使われます。送信する語に個人情報や機密情報が含まれる可能性があります。設定でいつでもオフにできます。",
        );
        ui.label(RichText::new(notice).small().weak());
        if !crate::keyboard::typo_reporting_available() {
            ui.label(
                RichText::new(tr("このビルドには報告先が設定されていません"))
                    .small()
                    .weak(),
            );
        }
    }

    fn typo_settings(&mut self, ui: &mut Ui) {
        let typo = &mut self.draft.typo;
        egui::ComboBox::from_id_salt("typo_provider")
            .selected_text(typo.provider.label())
            .show_ui(ui, |ui| {
                for provider in TypoProvider::ALL {
                    ui.selectable_value(&mut typo.provider, provider, provider.label());
                }
            });
        if typo.provider == TypoProvider::Off {
            return;
        }
        if typo.provider == TypoProvider::D1Local {
            self.model_panel(ui);
        } else if matches!(typo.provider, TypoProvider::D1 | TypoProvider::Custom) {
            ui.label("System One URL");
            ui.add(system_one_field(&mut typo.url).hint_text("http://127.0.0.1:8080/v1/systemone"));
            if typo.provider == TypoProvider::Custom {
                ui.label(tr("モデル名（任意）"));
                ui.add(system_one_field(&mut typo.model));
            }
        } else {
            ui.label(typo.endpoint());
        }
        if self.draft.typo.provider != TypoProvider::D1Local {
            self.api_key_field(ui);
            ui.label(
                RichText::new(tr("判定時は対象の語と前後の一部が設定先へ送信されます")).small(),
            );
        }
        // The load test needs the model, so it waits until after the welcome page.
        if !self.welcome {
            self.calibration_panel(ui);
        }
        self.misconversion_panel(ui);
        if self.draft.typo == self.settings.typo
            && let Some(error) = self.keyboard.typo_error()
        {
            ui.label(
                RichText::new(tr_args(
                    "誤字判定に失敗しました ({0})",
                    &[&error.to_string()],
                ))
                .color(ui.visuals().error_fg_color),
            );
        }
    }

    fn api_key_field(&mut self, ui: &mut Ui) {
        let scope = editable_api_key_scope(&self.draft.typo);
        let provider = self.draft.typo.provider;
        let saved = scope
            .as_ref()
            .is_some_and(|scope| self.draft.typo.protected_api_keys.contains_key(scope));
        let edit = scope
            .as_ref()
            .and_then(|scope| self.api_key_edits.get(scope));
        let mut text = match edit {
            Some(pending) => pending.clone().unwrap_or_default(),
            None => self
                .key_before_url(&self.draft.typo)
                .unwrap_or_default()
                .to_owned(),
        };
        ui.label(tr("APIキー"));
        let removed = matches!(edit, Some(None));
        let placeholder = if saved && !removed {
            tr("保存済み（変更する場合は入力）")
        } else {
            tr("APIキーを入力")
        };
        if ui
            .add(
                api_key_input(&mut text, placeholder)
                    .id_salt((self.draft.typo.key_variable(), scope.as_deref())),
            )
            .changed()
        {
            if let Some(scope) = &scope {
                if self.key_before_url(&self.draft.typo).is_some() {
                    self.api_key_before_url = None;
                }
                if text.trim().is_empty() {
                    self.api_key_edits.remove(scope);
                } else {
                    self.api_key_edits.insert(scope.clone(), Some(text));
                }
            } else {
                self.api_key_before_url = (!text.trim().is_empty()).then_some((provider, text));
            }
        }
        if saved
            && !removed
            && let Some(scope) = scope
            && ui.small_button(tr("保存済みのキーを削除")).clicked()
        {
            self.api_key_edits.insert(scope, None);
        }
    }

    fn key_before_url(&self, typo: &TypoSettings) -> Option<&str> {
        self.api_key_before_url
            .as_ref()
            .filter(|(provider, _)| *provider == typo.provider)
            .map(|(_, key)| key.as_str())
    }

    fn apply_api_key_edit(&self, typo: &mut TypoSettings, scope: &str) -> std::io::Result<()> {
        match self.api_key_edits.get(scope) {
            Some(Some(key)) => {
                let protected = vime::credentials::protect(key.trim(), scope)?;
                typo.protected_api_keys.insert(scope.to_owned(), protected);
            }
            Some(None) => {
                typo.protected_api_keys.remove(scope);
            }
            None if editable_api_key_scope(typo).as_deref() == Some(scope) => {
                if let Some(key) = self.key_before_url(typo) {
                    let protected = vime::credentials::protect(key.trim(), scope)?;
                    typo.protected_api_keys.insert(scope.to_owned(), protected);
                }
            }
            None => {}
        }
        Ok(())
    }

    fn model_panel(&mut self, ui: &mut Ui) {
        let selected = &mut self.draft.typo.d1_device;
        let before = *selected;
        ui.add_enabled_ui(self.model_download.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("推論デバイス"));
                widgets::radio(ui, selected, D1Device::Cpu, "CPU");
                widgets::radio(ui, selected, D1Device::Vulkan, tr("GPU（Vulkan）"));
                widgets::radio(ui, selected, D1Device::Cuda, tr("GPU（CUDA）"));
            });
        });
        let device = *selected;
        if device != before {
            self.model_error = None;
        }
        ui.label(RichText::new(tr("入力の判定はこのPC内で行います")).small());
        if let Some(download) = &self.model_download {
            let received = download.received();
            let total = download.total();
            widgets::progress(
                ui,
                received as f32 / total.max(1) as f32,
                format!(
                    "{:.0} / {:.0} MB",
                    received as f64 / 1_000_000.,
                    total as f64 / 1_000_000.
                ),
            );
            if ui
                .add_enabled(
                    !download.cancelling(),
                    Button::new(tr("ダウンロードを中止")),
                )
                .clicked()
            {
                download.cancel();
            }
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        } else if local_d1::installed(&self.directory, device) {
            ui.label(tr("d1-2B Q4_K_Mをダウンロード済み"));
        } else {
            let bytes = local_d1::required_bytes(&self.directory, device) as f64;
            let label = if local_d1::model_available(&self.directory) {
                tr_args(
                    "推論エンジンをダウンロード（約{0} MB）",
                    &[&format!("{:.0}", bytes / 1_000_000.)],
                )
            } else {
                tr_args(
                    "モデルをダウンロード（約{0} GB）",
                    &[&format!("{:.1}", bytes / 1_000_000_000.)],
                )
            };
            if ui.button(label).clicked() {
                self.start_model_download(ui.ctx(), device);
            }
        }
        ui.hyperlink_to(tr("モデルのライセンス"), local_d1::MODEL_LICENSE);
        if let Some(error) = &self.model_error {
            ui.label(
                RichText::new(tr_args(
                    "モデルを取得できませんでした ({0})",
                    &[&error.to_string()],
                ))
                .color(ui.visuals().error_fg_color),
            );
        }
    }

    /// The optional Japanese misconversion table. The dataset is fetched from
    /// Kyoto University only when the user asks and is counted on this PC.
    fn misconversion_panel(&mut self, ui: &mut Ui) {
        ui.add_space(8.);
        ui.label(RichText::new(tr("日本語の誤変換データ（任意）")).strong());
        if let Some(download) = &self.misconversion_download {
            if download.summarizing() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("データを集計しています"));
                });
            } else {
                let received = download.received();
                let total = misconversions::DATA_BYTES;
                widgets::progress(
                    ui,
                    received as f32 / total as f32,
                    format!(
                        "{:.0} / {:.0} MB",
                        received as f64 / 1_000_000.,
                        total as f64 / 1_000_000.
                    ),
                );
            }
            if ui
                .add_enabled(
                    !download.cancelling(),
                    Button::new(tr("ダウンロードを中止")),
                )
                .clicked()
            {
                download.cancel();
            }
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        } else if misconversions::installed(&self.directory) {
            ui.label(tr("誤変換データを取得済み"));
            if ui.small_button(tr("取得したデータを削除")).clicked() {
                match misconversions::remove(&self.directory) {
                    Ok(()) => {
                        self.misconversion_error = None;
                        self.keyboard.reload_misconversions();
                    }
                    Err(error) => self.misconversion_error = Some(error),
                }
            }
        } else {
            ui.label(
                RichText::new(tr(
                    "直されやすい漢字の語を、京都大学の公開データから集計して使います",
                ))
                .small(),
            );
            let megabytes = misconversions::DATA_BYTES as f64 / 1_000_000.;
            if ui
                .button(tr_args(
                    "ダウンロード（約{0} MB）",
                    &[&format!("{megabytes:.0}")],
                ))
                .clicked()
            {
                self.start_misconversion_download(ui.ctx());
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.hyperlink_to(
                tr("出典: 日本語Wikipedia入力誤りデータセット（京都大学）"),
                misconversions::SOURCE_PAGE,
            );
            ui.hyperlink_to(
                tr("データのライセンス（CC BY-SA 3.0）"),
                misconversions::LICENSE,
            );
        });
        if let Some(error) = &self.misconversion_error {
            ui.label(
                RichText::new(tr_args(
                    "誤変換データを取得できませんでした ({0})",
                    &[&error.to_string()],
                ))
                .color(ui.visuals().error_fg_color),
            );
        }
    }

    fn calibration_panel(&mut self, ui: &mut Ui) {
        let Some(key) = self.draft.typo.calibration_key().map(str::to_owned) else {
            return;
        };
        let profile = self
            .draft
            .typo
            .calibration
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let mut limits = profile.limits();
        let mut overrides = profile.overrides;
        let previous = overrides.clone();
        ui.add_space(8.);
        ui.label(RichText::new(tr("キャリブレーション")).strong());
        if let Some(measurement) = profile.measurement {
            ui.label(tr_args(
                "逐次p95 {0} ms · 選択時p95 {1} ms · 実測{2} req/s",
                &[
                    &measurement.sequential_p95_ms.to_string(),
                    &measurement.p95_ms.to_string(),
                    &format!("{:.2}", measurement.throughput),
                ],
            ));
        }
        let measuring = self.calibration_job.is_some();
        if ui
            .add_enabled(
                !measuring && self.can_calibrate(&self.draft.typo),
                Button::new(tr("負荷を測定")),
            )
            .clicked()
        {
            let mut typo = self.draft.typo.clone();
            let result = typo
                .api_key_scope()
                .map_or(Ok(()), |scope| self.apply_api_key_edit(&mut typo, &scope));
            if let Err(error) = result {
                self.calibration_error = Some((key.clone(), error));
            } else {
                self.start_calibration(typo);
            }
        }
        if self
            .calibration_job
            .as_ref()
            .is_some_and(|(target, _)| target == &key)
        {
            ui.label(tr("計測中（最大60秒）"));
        } else if let Some((target, error)) = &self.calibration_error
            && target == &key
        {
            ui.label(
                RichText::new(tr_args("計測に失敗しました ({0})", &[&error.to_string()]))
                    .color(ui.visuals().error_fg_color),
            );
        }
        let max_rate = limits.requests_per_second.max(100.0);
        if ui
            .add(
                widgets::Slider::new(&mut limits.concurrent, 1..=calibration::MAX_CONCURRENCY)
                    .text(tr("最大同時数")),
            )
            .changed()
        {
            overrides.concurrent = Some(limits.concurrent);
        }
        if ui
            .add(
                widgets::Slider::new(&mut limits.requests_per_second, 0.01..=max_rate)
                    .logarithmic(true)
                    .max_decimals(2)
                    .suffix(" req/s")
                    .text(tr("最大送信レート")),
            )
            .changed()
        {
            overrides.requests_per_second = Some(limits.requests_per_second);
        }
        if ui
            .add(
                widgets::Slider::new(
                    &mut limits.debounce_ms,
                    calibration::MIN_DEBOUNCE_MS..=calibration::MAX_DEBOUNCE_MS,
                )
                .suffix(" ms")
                .text(tr("入力待ち時間")),
            )
            .changed()
        {
            overrides.debounce_ms = Some(limits.debounce_ms);
        }
        if previous != Default::default() && ui.button(tr("自動設定に戻す")).clicked() {
            overrides = Default::default();
        }
        if overrides != previous {
            self.draft
                .typo
                .calibration
                .entry(key)
                .or_default()
                .overrides = overrides;
        }
    }

    fn can_calibrate(&self, typo: &TypoSettings) -> bool {
        typo.calibration_key().is_some()
            && if typo.provider == TypoProvider::D1Local {
                local_d1::installed(&self.directory, typo.d1_device)
            } else {
                vime::system_one::valid_url(typo.endpoint())
            }
    }

    fn start_calibration(&mut self, typo: TypoSettings) {
        let Some(key) = typo.calibration_key().map(str::to_owned) else {
            return;
        };
        self.calibration_attempts
            .insert(key.clone(), Instant::now());
        self.calibration_error = None;
        match self.keyboard.calibrate(typo, &self.directory) {
            Ok(job) => self.calibration_job = Some((key, job)),
            Err(error) => self.calibration_error = Some((key, error)),
        }
    }

    fn poll_calibration(&mut self, context: &egui::Context) {
        if let Some(result) = self
            .calibration_job
            .as_ref()
            .and_then(|(_, job)| job.result())
        {
            let (key, _) = self.calibration_job.take().unwrap();
            let result = result.and_then(|measurement| {
                let mut settings = self.settings.clone();
                settings
                    .typo
                    .calibration
                    .entry(key.clone())
                    .or_default()
                    .measurement = Some(measurement);
                settings.save(&self.directory)?;
                self.settings = settings;
                self.draft
                    .typo
                    .calibration
                    .entry(key.clone())
                    .or_default()
                    .measurement = Some(measurement);
                self.keyboard.configure_typo(
                    &self.settings.typo,
                    self.settings.report_typos,
                    &self.directory,
                );
                Ok(())
            });
            if let Err(error) = result {
                self.calibration_error = Some((key, error));
            }
            self.keyboard.warm_local_typo();
        }
        let now = Instant::now();
        if now >= self.calibration_check {
            self.calibration_check = now + Duration::from_secs(60);
            let typo = &self.settings.typo;
            if self.calibration_job.is_none()
                && self.can_calibrate(typo)
                && let Some(key) = typo.calibration_key()
                && typo
                    .calibration
                    .get(key)
                    .is_none_or(|profile: &Profile| profile.stale(calibration::now_seconds()))
                && self
                    .calibration_attempts
                    .get(key)
                    .is_none_or(|attempt| now.duration_since(*attempt) >= Duration::from_secs(3600))
            {
                self.start_calibration(typo.clone());
            }
        }
        context.request_repaint_after(self.calibration_check.saturating_duration_since(now));
    }
}

fn system_one_field(value: &mut String) -> egui::TextEdit<'_> {
    widgets::text_input(value).desired_width(420.)
}

fn api_key_input<'a>(value: &'a mut String, placeholder: &str) -> egui::TextEdit<'a> {
    system_one_field(value)
        .password(true)
        .hint_text(placeholder)
}

fn editable_api_key_scope(typo: &TypoSettings) -> Option<String> {
    typo.api_key_scope()
        .filter(|_| vime::system_one::valid_url(typo.endpoint()))
}

impl eframe::App for App {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        if self.tray.as_ref().is_some_and(Tray::take_exit_request) {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.dashboard.redraw |= self.update.poll();
        self.dashboard.redraw |= self.osc_query.as_mut().is_some_and(Discovery::poll);
        if let Some(result) = self.model_download.as_ref().and_then(Download::result) {
            self.model_download = None;
            self.model_error = result
                .err()
                .filter(|error| error.kind() != std::io::ErrorKind::Interrupted);
            if local_d1::installed(&self.directory, self.settings.typo.d1_device) {
                self.calibration_check = Instant::now();
                self.keyboard.warm_local_typo();
            }
        }
        if let Some(result) = self
            .misconversion_download
            .as_ref()
            .and_then(misconversions::Download::result)
        {
            self.misconversion_download = None;
            self.misconversion_error = result
                .err()
                .filter(|error| error.kind() != std::io::ErrorKind::Interrupted);
            self.keyboard.reload_misconversions();
        }
        self.poll_calibration(context);
        if i18n::language() != self.draft.language {
            // The language picker takes effect at once; saving only remembers it.
            i18n::set_language(self.draft.language);
            self.keyboard.status("");
            self.dashboard.redraw = true;
        }
        self.keyboard.poll_candidates();
        if std::mem::take(&mut self.auto_connect) {
            self.connect(context);
        }
        if self.hotkeys.as_ref().is_some_and(Hotkeys::pressed) {
            self.toggle();
        }
        if let Some(vr) = &mut self.vr {
            let frame = vr.poll();
            if let Some(loss) = frame.lost {
                self.reconnect.lost(loss, vr.visible());
                self.disconnect();
                self.reconnect.torn_down(Instant::now());
                self.steamvr_message = tr("SteamVRとの接続が終了しました").into();
            } else {
                let resume_world =
                    self.dashboard_visible && !frame.dashboard_visible && vr.visible();
                let resume_dashboard = !self.dashboard.active && frame.dashboard_active;
                self.dashboard_visible = frame.dashboard_visible;
                self.world_feedback = frame.keyboard_feedback;
                if let Ok(surfaces) = &mut self.surfaces {
                    // Retry timing from a hidden overlay must not carry over when it reappears.
                    if resume_world {
                        surfaces.keyboard.reset();
                        self.pending_world_keys = None;
                        self.last_world = None;
                        self.draw_errors[0] = None;
                    }
                    if resume_dashboard {
                        surfaces.dashboard.reset();
                        self.draw_errors[1] = None;
                    }
                }
                if resume_world || resume_dashboard {
                    self.paint_requested = None;
                }
                self.dashboard
                    .feed(frame.dashboard_active, frame.dashboard_events);
                if frame.toggle {
                    self.toggle();
                } else {
                    for presses in frame.keyboard_presses {
                        self.world_key_presses(presses);
                        if self.world_keys.is_none() {
                            break;
                        }
                    }
                    self.world_key_repeats(frame.keyboard_down);
                }
            }
        }
        if self.dashboard.held_key().is_some()
            && let Some(action) = self.repeaters[DASHBOARD].repeat_while(true, Instant::now())
        {
            self.keyboard_action(action);
        }
        self.poll_reconnect(context);
        let now = Instant::now();
        self.poll_osc_typing(context, now);
        let desktop_minimized = context.input(|input| input.viewport().minimized == Some(true));
        if !desktop_minimized && !self.tray.as_ref().is_some_and(Tray::hidden) {
            context.request_repaint_after(self.keyboard.caret_blink(now).1);
            if let Some(vr) = &self.vr {
                let remaining = self
                    .steamvr_auto_launch
                    .map_or(Duration::ZERO, |(_, checked)| {
                        AUTO_LAUNCH_CHECK_INTERVAL.saturating_sub(now - checked)
                    });
                if remaining.is_zero() {
                    self.steamvr_auto_launch = Some((vr.auto_launch_enabled(), now));
                    context.request_repaint_after(AUTO_LAUNCH_CHECK_INTERVAL);
                } else {
                    context.request_repaint_after(remaining);
                }
            }
        }
        self.schedule_vr_deadlines(context, now);
        if let Some(delay) = self.overlay_paint_delay(now) {
            let hidden_retry = self.paint_requested.map_or(Duration::ZERO, |last| {
                HIDDEN_PAINT_RETRY.saturating_sub(now - last)
            });
            let delay = delay.max(hidden_retry);
            if delay.is_zero() {
                self.paint_requested = Some(now);
                context.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            } else {
                context.request_repaint_after(delay);
            }
        }
        // A press from a VR controller or the dashboard repaints in this frame.
        if std::mem::take(&mut self.theme_toggle) {
            self.toggle_theme(context);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.paint_requested = None;
        self.paint_overlay(ui.ctx());
        if !self.tray.as_ref().is_some_and(Tray::hidden)
            && ui.input(|input| input.viewport().minimized != Some(true))
        {
            self.desktop_ui(ui);
        }
        // A click on the desktop window's keyboard.
        if std::mem::take(&mut self.theme_toggle) {
            self.toggle_theme(ui.ctx());
        }
        let now = Instant::now();
        self.poll_osc_typing(ui.ctx(), now);
        self.schedule_vr_deadlines(ui.ctx(), now);
        if let Some(delay) = self.overlay_paint_delay(now) {
            ui.ctx().request_repaint_after(delay);
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.disconnect();
        if gl.is_some()
            && let Ok(surfaces) = std::mem::replace(&mut self.surfaces, Err(String::new()))
        {
            surfaces.keyboard.destroy();
            surfaces.dashboard.destroy();
        }
        self.update.apply_on_exit();
    }
}

impl App {
    fn desktop_ui(&mut self, ui: &mut Ui) {
        // The root ui is rebuilt by eframe, including after a hidden-window VR frame.
        if matches!(self.steamvr_auto_launch, Some((false, _))) {
            steamvr_auto_launch_warning(ui);
        }
        let margin = if ui.available_width() >= WIDE_LAYOUT {
            Margin::symmetric(24, 20)
        } else {
            Margin::symmetric(16, 12)
        };
        Frame::new()
            .fill(Palette::of(ui.ctx()).panel)
            .inner_margin(margin)
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        let width = ui.available_width().min(MAX_PAGE_WIDTH);
                        ui.with_layout(Layout::top_down(Align::Center), |ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(width, 0.),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    self.page(ui);
                                },
                            );
                        });
                    });
            });
        self.release_notes_popup(ui.ctx());
    }

    fn release_notes_popup(&mut self, context: &egui::Context) {
        if !self.release_notes_open {
            return;
        }
        let notes = release_notes::bundled(i18n::language());
        let screen = context.content_rect();
        let width = (screen.width() - 72.).clamp(240., 520.);
        let height = (screen.height() - 200.).max(96.);
        let clicked = egui::Modal::new(egui::Id::unique("release_notes"))
            .frame(panel(Palette::of(context)).inner_margin(20))
            .show(context, |ui| {
                ui.set_width(width);
                ui.label(
                    RichText::new(tr_args("ViME {0}の新機能", &[CURRENT_VERSION]))
                        .size(20.)
                        .strong(),
                );
                ui.add_space(12.);
                ScrollArea::vertical()
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for paragraph in &notes.intro {
                            ui.label(paragraph);
                        }
                        for section in &notes.sections {
                            ui.add_space(16.);
                            ui.label(RichText::new(&section.heading).size(15.).strong());
                            for item in &section.items {
                                ui.add_space(8.);
                                if let Some(title) = &item.title {
                                    ui.label(RichText::new(title).strong());
                                }
                                ui.label(RichText::new(&item.body).weak());
                            }
                        }
                    });
                ui.add_space(16.);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    ui.add(primary(ui, tr("閉じる")).min_size(egui::vec2(96., 32.)))
                        .clicked()
                })
                .inner
            })
            .inner;
        let escaped =
            context.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if clicked || escaped {
            self.dismiss_release_notes(context);
        }
    }

    fn dismiss_release_notes(&mut self, context: &egui::Context) {
        self.release_notes_open = false;
        if let Err(error) =
            release_notes::acknowledge(&mut self.settings, &self.directory, CURRENT_VERSION)
        {
            self.settings_error = true;
            self.settings_message = tr_args("設定を保存できません ({0})", &[&error.to_string()]);
        }
        self.draft.last_seen_release_notes_version =
            self.settings.last_seen_release_notes_version.clone();
        context.request_repaint();
    }
}

fn steamvr_auto_launch_warning(ui: &mut Ui) {
    let palette = Palette::of(ui.ctx());
    let ink = palette.warning_ink;
    Frame::new()
        .fill(palette.warning)
        .inner_margin(Margin::symmetric(16, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr("SteamVR起動時のViME自動起動がオフです"))
                    .color(ink)
                    .strong(),
            );
            ui.label(
                RichText::new(tr("SteamVRの「スタートアップ／シャットダウン」→「スタートアップオーバーレイアプリを選択」でViMEをオンにしてください。"))
                    .color(ink),
            );
        });
}

fn primary<'a>(ui: &Ui, label: &str) -> Button<'a> {
    dashboard::primary(ui.ctx(), label)
}

fn panel(palette: &Palette) -> Frame {
    Frame::new()
        .fill(palette.card)
        .stroke(Stroke::new(1., palette.border))
        .corner_radius(8)
        .inner_margin(16)
}

fn card(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    panel(Palette::of(ui.ctx())).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        content(ui);
    });
}

fn section(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
    card(ui, |ui| {
        ui.label(RichText::new(title).size(15.).strong());
        ui.add_space(8.);
        content(ui);
    });
}

fn windows_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    if let Some(windows) = env::var_os("WINDIR") {
        let folder = PathBuf::from(windows).join("Fonts");
        // Noto Sans JP for Japanese and Latin text alike, so the keys and the
        // window share one typeface. Segoe UI and the UI variants of the other
        // Japanese and Korean system fonts stay behind it for machines without
        // Noto and for scripts it lacks. They go in front of egui's bundled
        // fonts, which stay behind as a last fallback.
        let user_folder = env::var_os("LOCALAPPDATA")
            .map(|local| PathBuf::from(local).join("Microsoft/Windows/Fonts"));
        let mut front = 0;
        for (name, file, index) in [
            ("noto-sans-jp", "NotoSansJP-VF.ttf", 0),
            ("segoe-ui", "segoeui.ttf", 0),
            ("yu-gothic-ui", "YuGothR.ttc", 1),
            ("meiryo-ui", "meiryo.ttc", 1),
            ("malgun", "malgun.ttf", 0),
            ("symbols", "seguisym.ttf", 0),
        ] {
            // Fonts installed for one user live outside the Windows folder.
            let data = read_font(&folder, file, index).or_else(|| {
                user_folder
                    .as_deref()
                    .and_then(|user| read_font(user, file, index))
            });
            let data = data.map(|mut data| {
                if name == "noto-sans-jp" {
                    // The variable font's default instance is lighter than
                    // Regular, so ask for the Regular weight explicitly.
                    Arc::make_mut(&mut data).tweak.coords =
                        egui::epaint::text::VariationCoords::new([("wght", 400.)]);
                }
                data
            });
            if let Some(data) = data {
                fonts.font_data.insert(name.to_owned(), data);
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .insert(front, name.to_owned());
                front += 1;
            }
        }
        if let Some(data) = read_font(&folder, "seguiemj.ttf", 0) {
            fonts.font_data.insert("emoji".to_owned(), data);
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("emoji".to_owned());
        }
    }
    fonts
}

fn read_font(folder: &Path, file: &str, index: u32) -> Option<Arc<FontData>> {
    let mut data = FontData::from_owned(fs::read(folder.join(file)).ok()?);
    data.index = index;
    Some(Arc::new(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_url_and_masked_key_fields_accept_paste() {
        for (password, pasted) in [
            (false, "http://127.0.0.1:8080/v1/systemone"),
            (true, "synthetic-test-key"),
        ] {
            let context = egui::Context::default();
            let mut value = String::new();
            let mut render = |events, focus| {
                let mut output = context.run_ui(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let field = if password {
                            api_key_input(&mut value, "API key")
                        } else {
                            system_one_field(&mut value)
                        };
                        let response = ui.add(field.id_salt("paste_test"));
                        if focus {
                            response.request_focus();
                        }
                    },
                );
                output.textures_delta.clear();
            };
            render(Vec::new(), true);
            render(vec![egui::Event::Paste(pasted.into())], false);
            assert_eq!(value, pasted);
        }
    }
}
