use gtk::gdk;
use gtk::prelude::*;
use searchup::config::LauncherTheme;
use std::fmt::Write;

struct Palette {
    background: (u8, u8, u8),
    surface: &'static str,
    foreground: &'static str,
    secondary: &'static str,
    accent: &'static str,
    highlight: &'static str,
    files: &'static str,
    online: &'static str,
    on_accent: &'static str,
}

impl Palette {
    fn for_theme(theme: LauncherTheme) -> Self {
        match theme {
            LauncherTheme::Aurora => Self {
                background: (12, 18, 36),
                surface: "#111933",
                foreground: "#f2f5ff",
                secondary: "#c2cee8",
                accent: "#91aaff",
                highlight: "#cab0ff",
                files: "#99e1f4",
                online: "#71e0cc",
                on_accent: "#131d3a",
            },
            LauncherTheme::Graphite => Self {
                background: (23, 25, 30),
                surface: "#23262e",
                foreground: "#f2f4f7",
                secondary: "#c4c9d3",
                accent: "#c4cfdf",
                highlight: "#bbc4da",
                files: "#a9c6dd",
                online: "#b3dbd2",
                on_accent: "#20252d",
            },
            LauncherTheme::Glacier => Self {
                background: (240, 246, 253),
                surface: "#ffffff",
                foreground: "#19283d",
                secondary: "#465a75",
                accent: "#355bb0",
                highlight: "#6346a0",
                files: "#206782",
                online: "#1a776b",
                on_accent: "#ffffff",
            },
            LauncherTheme::Evergreen => Self {
                background: (11, 30, 26),
                surface: "#142e28",
                foreground: "#edf9f3",
                secondary: "#b8d6ca",
                accent: "#7ddeb8",
                highlight: "#b0d7a0",
                files: "#a0e9d3",
                online: "#8be1b5",
                on_accent: "#15332b",
            },
            LauncherTheme::Orchid => Self {
                background: (30, 21, 43),
                surface: "#2d203f",
                foreground: "#fbf4ff",
                secondary: "#d9c6e9",
                accent: "#d8adff",
                highlight: "#f4acd5",
                files: "#bfc0ff",
                online: "#9addd4",
                on_accent: "#321b42",
            },
        }
    }
}

pub(crate) fn theme_css(theme: LauncherTheme, opacity: u8) -> String {
    let palette = Palette::for_theme(theme);
    let (red, green, blue) = palette.background;
    let alpha = f64::from(opacity) / 100.0;
    let mut css =
        format!("@define-color searchup_background rgba({red}, {green}, {blue}, {alpha:.2});\n");
    let _ = writeln!(
        css,
        "@define-color searchup_opaque rgb({red}, {green}, {blue});"
    );
    for (name, color) in [
        ("surface", palette.surface),
        ("foreground", palette.foreground),
        ("secondary", palette.secondary),
        ("accent", palette.accent),
        ("highlight", palette.highlight),
        ("files", palette.files),
        ("online", palette.online),
        ("on_accent", palette.on_accent),
    ] {
        let _ = writeln!(css, "@define-color searchup_{name} {color};");
    }
    css
}

pub(crate) fn brand(title: &str) -> gtk::Box {
    let brand = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    let mark = gtk::Image::from_icon_name("system-search-symbolic");
    mark.add_css_class("brand-mark");
    mark.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(title));
    label.add_css_class("brand");
    brand.append(&mark);
    brand.append(&label);
    brand
}

pub(crate) fn preview(theme: LauncherTheme) -> gtk::DrawingArea {
    let palette = Palette::for_theme(theme);
    let (red, green, blue) = palette.background;
    let background = gdk::RGBA::new(
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
        1.0,
    );
    let surface = gdk::RGBA::parse(palette.surface).expect("valid built-in surface color");
    let accent = gdk::RGBA::parse(palette.accent).expect("valid built-in accent color");
    let highlight = gdk::RGBA::parse(palette.highlight).expect("valid built-in highlight color");
    let preview = gtk::DrawingArea::builder()
        .content_width(82)
        .content_height(52)
        .hexpand(true)
        .build();
    preview.set_draw_func(move |_, cr, width, height| {
        cr.scale(f64::from(width) / 100.0, f64::from(height) / 56.0);
        for (color, opacity, x, y, width, height) in [
            (background, 1.0, 0.0, 0.0, 100.0, 56.0),
            (surface, 1.0, 10.0, 10.0, 80.0, 10.0),
            (accent, 0.34, 10.0, 10.0, 80.0, 1.0),
            (accent, 1.0, 15.0, 14.0, 32.0, 2.0),
            (highlight, 0.27, 10.0, 26.0, 80.0, 14.0),
            (accent, 1.0, 15.0, 31.0, 6.0, 5.0),
            (highlight, 0.86, 26.0, 32.0, 37.0, 2.0),
            (accent, 0.48, 15.0, 46.0, 37.0, 2.0),
        ] {
            cr.set_source_rgba(
                f64::from(color.red()),
                f64::from(color.green()),
                f64::from(color.blue()),
                opacity,
            );
            cr.rectangle(x, y, width, height);
            let _ = cr.fill();
        }
    });
    preview
}
