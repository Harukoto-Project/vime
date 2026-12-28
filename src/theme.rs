#[derive(Debug)]
pub struct Tokens {
    pub dark: bool,
    pub canvas: u32,
    pub surface: u32,
    pub input: u32,
    pub track: u32,
    pub key: u32,
    pub border: u32,
    pub control_border: u32,
    pub ink: u32,
    pub secondary: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub selected: u32,
    pub selected_border: u32,
    pub selected_ink: u32,
    pub clause: u32,
    pub hover: u32,
    pub pressed: u32,
    pub hover_border: u32,
    pub disabled: u32,
    pub disabled_border: u32,
    pub disabled_ink: u32,
    pub correction: u32,
    pub correction_border: u32,
    pub correction_ink: u32,
    pub success: u32,
    pub error: u32,
    pub warning: u32,
    pub warning_ink: u32,
}

pub const LIGHT: Tokens = Tokens {
    dark: false,
    canvas: 0xf5f5f6,
    surface: 0xffffff,
    input: 0xffffff,
    track: 0xe8e8eb,
    key: 0xffffff,
    border: 0xdcdce0,
    control_border: 0x83838a,
    ink: 0x1b1b1f,
    secondary: 0x55555d,
    accent: 0x1a5fd0,
    on_accent: 0xffffff,
    selected: 0xe3edfc,
    selected_border: 0x1a5fd0,
    selected_ink: 0x0f4596,
    clause: 0xd3e3fb,
    hover: 0xf0f0f2,
    pressed: 0xe4e4e7,
    hover_border: 0x5f5f66,
    disabled: 0xf0f0f2,
    disabled_border: 0xd4d4d8,
    disabled_ink: 0x72727a,
    correction: 0xe3f3e8,
    correction_border: 0x2e7d4f,
    correction_ink: 0x14602f,
    success: 0x1a7340,
    error: 0xb3261e,
    warning: 0xfff2cc,
    warning_ink: 0x6f4500,
};

pub const DARK: Tokens = Tokens {
    dark: true,
    canvas: 0x151515,
    surface: 0x1c1c1c,
    input: 0x121212,
    track: 0x2a2a2a,
    key: 0x262626,
    border: 0x333333,
    control_border: 0x787878,
    ink: 0xf2f2f2,
    secondary: 0xb4b4b8,
    accent: 0x82b4ff,
    on_accent: 0x0b1f3d,
    selected: 0x1d2f4a,
    selected_border: 0x5b93e0,
    selected_ink: 0xdce9ff,
    clause: 0x24416a,
    hover: 0x303030,
    pressed: 0x3a3a3a,
    hover_border: 0x9a9a9a,
    disabled: 0x1f1f1f,
    disabled_border: 0x333333,
    disabled_ink: 0x86868a,
    correction: 0x163222,
    correction_border: 0x3f9d66,
    correction_ink: 0xa6e8bf,
    success: 0x6fd695,
    error: 0xffb4ab,
    warning: 0x3a2e14,
    warning_ink: 0xffdc8a,
};

pub fn relative_luminance(color: u32) -> f64 {
    let channel = |shift: u32| {
        let value = f64::from((color >> shift) & 0xff) / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

pub fn contrast_ratio(first: u32, second: u32) -> f64 {
    let (first, second) = (relative_luminance(first), relative_luminance(second));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn require(tokens: &Tokens, name: &str, color: u32, backgrounds: &[u32], minimum: f64) {
        for &background in backgrounds {
            let ratio = contrast_ratio(color, background);
            assert!(
                ratio >= minimum,
                "dark={} {name} {color:06x} on {background:06x}: {ratio:.2} < {minimum}",
                tokens.dark
            );
        }
    }

    #[test]
    fn contrast_ratio_matches_the_wcag_extremes() {
        assert!((contrast_ratio(0x000000, 0xffffff) - 21.).abs() < 0.001);
        assert!((contrast_ratio(0x777777, 0x777777) - 1.).abs() < 0.001);
    }

    #[test]
    fn text_meets_wcag_aa_in_both_themes() {
        for tokens in [&LIGHT, &DARK] {
            let surfaces = [
                tokens.canvas,
                tokens.surface,
                tokens.input,
                tokens.key,
                tokens.hover,
            ];
            require(tokens, "ink", tokens.ink, &surfaces, 4.5);
            require(tokens, "secondary", tokens.secondary, &surfaces, 4.5);
            require(tokens, "accent", tokens.accent, &surfaces, 4.5);
            require(tokens, "success", tokens.success, &surfaces[..2], 4.5);
            require(tokens, "error", tokens.error, &surfaces[..2], 4.5);
            require(
                tokens,
                "warning_ink",
                tokens.warning_ink,
                &[tokens.canvas, tokens.surface, tokens.warning],
                4.5,
            );
            require(tokens, "on_accent", tokens.on_accent, &[tokens.accent], 4.5);
            require(
                tokens,
                "selected_ink",
                tokens.selected_ink,
                &[tokens.selected, tokens.clause],
                4.5,
            );
            require(
                tokens,
                "correction_ink",
                tokens.correction_ink,
                &[tokens.correction],
                4.5,
            );
            require(tokens, "ink", tokens.ink, &[tokens.pressed], 4.5);
            require(
                tokens,
                "disabled_ink",
                tokens.disabled_ink,
                &[tokens.disabled],
                3.0,
            );
        }
    }

    #[test]
    fn accents_status_colors_and_control_borders_stand_out_in_both_themes() {
        for tokens in [&LIGHT, &DARK] {
            let surfaces = [tokens.canvas, tokens.surface, tokens.key];
            for (name, color) in [
                ("accent", tokens.accent),
                ("success", tokens.success),
                ("error", tokens.error),
                ("control_border", tokens.control_border),
                ("hover_border", tokens.hover_border),
                ("selected_border", tokens.selected_border),
                ("correction_border", tokens.correction_border),
            ] {
                require(tokens, name, color, &surfaces, 3.0);
            }
        }
    }

    #[test]
    fn dark_surfaces_are_neutral_and_never_pure_black() {
        for color in [DARK.canvas, DARK.surface, DARK.input, DARK.key] {
            assert_ne!(color, 0);
            assert_eq!(color >> 16, color & 0xff);
            assert_eq!((color >> 8) & 0xff, color & 0xff);
        }
    }
}
