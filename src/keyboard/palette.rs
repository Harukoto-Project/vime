use eframe::egui::{
    self, Color32, CornerRadius, Shadow, Stroke, ThemePreference, Visuals,
    style::{ScrollStyle, Selection, WidgetVisuals},
    vec2,
};
use vime::{
    settings::KeyboardTheme,
    theme::{self, Tokens},
};

/// The flat colors shared by the keyboard, the SteamVR dashboard and the
/// desktop window. The theme chosen in Settings picks one of the two palettes.
pub(crate) struct Palette {
    pub dark: bool,
    pub panel: Color32,
    /// Raised surfaces such as the cards of the desktop window.
    pub card: Color32,
    pub input: Color32,
    pub track: Color32,
    pub key: Color32,
    pub border: Color32,
    pub input_border: Color32,
    pub ink: Color32,
    pub secondary: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub selected: Color32,
    pub selected_border: Color32,
    pub selected_ink: Color32,
    pub clause: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub hover_border: Color32,
    pub disabled: Color32,
    pub disabled_border: Color32,
    pub disabled_ink: Color32,
    pub correction: Color32,
    pub correction_border: Color32,
    pub correction_ink: Color32,
    pub success: Color32,
    pub error: Color32,
    pub warning: Color32,
    pub warning_ink: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const fn palette(tokens: &Tokens) -> Palette {
    Palette {
        dark: tokens.dark,
        panel: rgb(tokens.canvas),
        card: rgb(tokens.surface),
        input: rgb(tokens.input),
        track: rgb(tokens.track),
        key: rgb(tokens.key),
        border: rgb(tokens.border),
        input_border: rgb(tokens.control_border),
        ink: rgb(tokens.ink),
        secondary: rgb(tokens.secondary),
        accent: rgb(tokens.accent),
        on_accent: rgb(tokens.on_accent),
        selected: rgb(tokens.selected),
        selected_border: rgb(tokens.selected_border),
        selected_ink: rgb(tokens.selected_ink),
        clause: rgb(tokens.clause),
        hover: rgb(tokens.hover),
        pressed: rgb(tokens.pressed),
        hover_border: rgb(tokens.hover_border),
        disabled: rgb(tokens.disabled),
        disabled_border: rgb(tokens.disabled_border),
        disabled_ink: rgb(tokens.disabled_ink),
        correction: rgb(tokens.correction),
        correction_border: rgb(tokens.correction_border),
        correction_ink: rgb(tokens.correction_ink),
        success: rgb(tokens.success),
        error: rgb(tokens.error),
        warning: rgb(tokens.warning),
        warning_ink: rgb(tokens.warning_ink),
    }
}

const LIGHT: Palette = palette(&theme::LIGHT);
const DARK: Palette = palette(&theme::DARK);

impl Palette {
    pub fn for_theme(theme: KeyboardTheme) -> &'static Self {
        match theme {
            KeyboardTheme::Light => &LIGHT,
            KeyboardTheme::Dark => &DARK,
        }
    }

    pub fn install(&self, context: &egui::Context) {
        install_styles(context);
        context.set_theme(if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
    }

    pub fn install_system(context: &egui::Context) {
        install_styles(context);
        context.set_theme(ThemePreference::System);
    }

    pub fn of(context: &egui::Context) -> &'static Self {
        match context.theme() {
            egui::Theme::Light => &LIGHT,
            egui::Theme::Dark => &DARK,
        }
    }

    fn visuals(&self) -> Visuals {
        let mut visuals = if self.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        visuals.override_text_color = None;
        visuals.weak_text_color = Some(self.secondary);
        visuals.hyperlink_color = self.accent;
        visuals.error_fg_color = self.error;
        visuals.warn_fg_color = self.warning_ink;
        visuals.panel_fill = self.panel;
        visuals.window_fill = self.card;
        visuals.window_stroke = Stroke::new(1., self.border);
        visuals.extreme_bg_color = self.input;
        visuals.faint_bg_color = self.hover;
        visuals.code_bg_color = self.track;
        // Selected buttons keep the frame of an unselected one; their text takes
        // `selection.stroke`, which also outlines a focused text field.
        visuals.selection = Selection {
            bg_fill: self.selected,
            stroke: Stroke::new(1., self.selected_ink),
        };
        visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
        visuals.striped = false;
        visuals.disabled_alpha = 0.7;
        visuals.window_corner_radius = CornerRadius::same(8);
        visuals.menu_corner_radius = CornerRadius::same(6);
        let shadow = Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(if self.dark { 120 } else { 36 }),
        };
        visuals.popup_shadow = shadow;
        visuals.window_shadow = shadow;

        let ink = Stroke::new(1., self.ink);
        let radius = CornerRadius::same(6);
        let widget = |fill: Color32, rail: Color32, border: Color32| WidgetVisuals {
            weak_bg_fill: fill,
            bg_fill: rail,
            bg_stroke: Stroke::new(1., border),
            corner_radius: radius,
            fg_stroke: ink,
            expansion: 0.,
        };
        let widgets = &mut visuals.widgets;
        widgets.noninteractive = widget(self.card, self.card, self.border);
        widgets.inactive = widget(self.key, self.track, self.input_border);
        widgets.hovered = widget(self.hover, self.hover, self.hover_border);
        widgets.active = widget(self.pressed, self.pressed, self.hover_border);
        widgets.open = widget(self.hover, self.hover, self.hover_border);
        visuals
    }
}

fn install_styles(context: &egui::Context) {
    context.set_visuals_of(egui::Theme::Light, LIGHT.visuals());
    context.set_visuals_of(egui::Theme::Dark, DARK.visuals());
    context.all_styles_mut(|style| {
        style.spacing.item_spacing = vec2(8., 8.);
        style.spacing.button_padding = vec2(12., 6.);
        style.spacing.interact_size = vec2(40., 32.);
        style.spacing.combo_width = 0.;
        style.spacing.scroll = ScrollStyle::floating();
    });
}
