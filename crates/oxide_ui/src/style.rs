//! Stili dei documenti tradotti nei componenti di `bevy_ui`.
//!
//! Misure, colori e tracce della griglia nei file sono testo in stile CSS
//! (`"12px"`, `"#ffcc00"`, `"1fr 2fr"`): qui si leggono. Un valore sbagliato
//! è un errore del documento (riportato al caricamento) e al disegno si ignora.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bevy::prelude::*;
use bevy::text::{FontSize, Justify, LineBreak};
use oxide_protocol::ui::{self as model, Style};

use crate::assets::UiContent;

/// Il tema risolto di un documento: colori già letti, misure, font e classi.
/// Condiviso (`Arc`) da tutti i widget di un albero.
pub struct ThemeCtx {
    pub colors: HashMap<String, Color>,
    pub sizes: HashMap<String, f32>,
    /// Nome → percorso nel Content.
    pub font_paths: HashMap<String, String>,
    pub classes: BTreeMap<String, Style>,
    server: AssetServer,
    content: UiContent,
}

impl ThemeCtx {
    pub fn new(theme: &model::Theme, server: AssetServer, content: UiContent) -> (Self, Vec<String>) {
        let mut errors = Vec::new();
        let mut colors = HashMap::new();
        // I nomi possono riferirsi ad altri nomi: due passate bastano per i casi reali.
        for _ in 0..2 {
            for (name, value) in &theme.colors {
                if let Some(color) = parse_color_with(value, &colors) {
                    colors.insert(name.clone(), color);
                }
            }
        }
        for (name, value) in &theme.colors {
            if !colors.contains_key(name) {
                errors.push(format!("theme color {name:?}: invalid value {value:?}"));
            }
        }
        let ctx = Self {
            colors,
            sizes: theme.sizes.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            font_paths: theme.fonts.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            classes: theme.styles.clone(),
            server,
            content,
        };
        (ctx, errors)
    }

    pub fn color(&self, text: &str) -> Option<Color> {
        parse_color_with(text, &self.colors)
    }

    pub fn val(&self, text: &str) -> Option<Val> {
        parse_val(text, &self.sizes)
    }

    /// Il font per nome del tema o percorso; senza, il font `default` del tema.
    pub fn font(&self, name: Option<&str>) -> Option<Handle<Font>> {
        let name = name.unwrap_or("default");
        let path = self.font_paths.get(name).map_or(name, String::as_str);
        if !(path.ends_with(".ttf") || path.ends_with(".otf")) {
            return None;
        }
        Some(self.server.load(self.content.resolve(path)))
    }

    pub fn server(&self) -> &AssetServer {
        &self.server
    }

    pub fn content(&self) -> &UiContent {
        &self.content
    }

    /// Lo stile di un widget: classe del tipo, classi del widget, stile in linea.
    pub fn widget_style(&self, widget: &model::Widget) -> Style {
        let mut style = Style::default();
        if let Some(class) = self.classes.get(widget.kind.class()) {
            style.merge(class);
        }
        for name in &widget.class {
            if let Some(class) = self.classes.get(name) {
                style.merge(class);
            }
        }
        style.merge(&widget.style);
        style
    }

    /// Una classe interna (parti di slider, dropdown...): `None` se il tema non c'è l'ha.
    pub fn class(&self, name: &str) -> Style {
        self.classes.get(name).cloned().unwrap_or_default()
    }

    /// Gli errori di uno stile (valori che non si leggono, classi che mancano).
    pub fn validate(&self, widget: &model::Widget, errors: &mut Vec<String>, at: &str) {
        for name in &widget.class {
            if !self.classes.contains_key(name) {
                errors.push(format!("{at}: unknown style class {name:?}"));
            }
        }
        validate_style(self, &widget.style, errors, at);
    }
}

fn validate_style(ctx: &ThemeCtx, style: &Style, errors: &mut Vec<String>, at: &str) {
    let vals = [
        ("width", &style.width),
        ("height", &style.height),
        ("min_width", &style.min_width),
        ("min_height", &style.min_height),
        ("max_width", &style.max_width),
        ("max_height", &style.max_height),
        ("left", &style.left),
        ("right", &style.right),
        ("top", &style.top),
        ("bottom", &style.bottom),
        ("basis", &style.basis),
        ("outline_width", &style.outline_width),
    ];
    for (name, value) in vals {
        if let Some(value) = value
            && ctx.val(value).is_none()
        {
            errors.push(format!("{at}: {name} {value:?} is not a size (\"12px\", \"50%\", \"auto\", \"$name\")"));
        }
    }
    for (name, value) in [("padding", &style.padding), ("margin", &style.margin), ("border", &style.border), ("gap", &style.gap)] {
        if let Some(value) = value
            && parse_edges(value, &ctx.sizes).is_none()
        {
            errors.push(format!("{at}: {name} {value:?} is not a list of 1, 2 or 4 sizes"));
        }
    }
    for (name, value) in [
        ("background", &style.background),
        ("border_color", &style.border_color),
        ("outline", &style.outline),
        ("color", &style.color),
        ("accent", &style.accent),
        ("track", &style.track),
    ] {
        if let Some(value) = value
            && ctx.color(value).is_none()
        {
            errors.push(format!("{at}: {name} {value:?} is not a color (\"#rrggbb\" or a theme color)"));
        }
    }
    for (name, value) in [("columns", &style.columns), ("rows", &style.rows)] {
        if let Some(value) = value
            && parse_tracks(value, &ctx.sizes).is_none()
        {
            errors.push(format!("{at}: {name} {value:?} is not a grid template (\"1fr 120px auto\")"));
        }
    }
    for (name, value) in [("column", &style.column), ("row", &style.row)] {
        if let Some(value) = value
            && parse_placement(value).is_none()
        {
            errors.push(format!("{at}: {name} {value:?} is not a grid placement (\"2\", \"span 2\", \"1 / 3\")"));
        }
    }
    if let Some(radius) = &style.radius
        && parse_radius(radius, &ctx.sizes).is_none()
    {
        errors.push(format!("{at}: radius {radius:?} is not 1 or 4 sizes"));
    }
    for state in [&style.hover, &style.pressed, &style.focus, &style.disabled, &style.checked].into_iter().flatten() {
        validate_style(ctx, state, errors, at);
    }
}

/// `"12px"`, `"12"`, `"50%"`, `"10vw"`, `"10vh"`, `"5vmin"`, `"5vmax"`, `"auto"`, `"$nome"`.
pub fn parse_val(text: &str, sizes: &HashMap<String, f32>) -> Option<Val> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("auto") {
        return Some(Val::Auto);
    }
    if let Some(name) = text.strip_prefix('$') {
        return sizes.get(name).map(|v| Val::Px(*v));
    }
    if let Some(name) = text.strip_prefix("-$") {
        return sizes.get(name).map(|v| Val::Px(-*v));
    }
    let number_end = text.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(text.len());
    let (number, unit) = text.split_at(number_end);
    let number: f32 = number.parse().ok()?;
    Some(match unit.trim() {
        "" | "px" => Val::Px(number),
        "%" => Val::Percent(number),
        "vw" => Val::Vw(number),
        "vh" => Val::Vh(number),
        "vmin" => Val::VMin(number),
        "vmax" => Val::VMax(number),
        _ => return None,
    })
}

/// 1, 2, 3 o 4 misure come in CSS (sopra, destra, sotto, sinistra).
pub fn parse_edges(text: &str, sizes: &HashMap<String, f32>) -> Option<UiRect> {
    let values: Vec<Val> = text.split_whitespace().map(|part| parse_val(part, sizes)).collect::<Option<_>>()?;
    Some(match values.as_slice() {
        [all] => UiRect::all(*all),
        [vertical, horizontal] => UiRect::axes(*horizontal, *vertical),
        [top, horizontal, bottom] => UiRect::new(*horizontal, *horizontal, *top, *bottom),
        [top, right, bottom, left] => UiRect::new(*left, *right, *top, *bottom),
        _ => return None,
    })
}

pub fn parse_radius(text: &str, sizes: &HashMap<String, f32>) -> Option<BorderRadius> {
    let values: Vec<Val> = text.split_whitespace().map(|part| parse_val(part, sizes)).collect::<Option<_>>()?;
    Some(match values.as_slice() {
        [all] => BorderRadius::all(*all),
        [tl, tr, br, bl] => BorderRadius::new(*tl, *tr, *br, *bl),
        _ => return None,
    })
}

/// Colori per nome di CSS più usati.
fn named_color(name: &str) -> Option<Color> {
    Some(match name.to_ascii_lowercase().as_str() {
        "transparent" | "none" => Color::NONE,
        "white" => Color::WHITE,
        "black" => Color::BLACK,
        "red" => Color::srgb(1.0, 0.0, 0.0),
        "green" => Color::srgb(0.0, 0.5, 0.0),
        "blue" => Color::srgb(0.0, 0.0, 1.0),
        "yellow" => Color::srgb(1.0, 1.0, 0.0),
        "gray" | "grey" => Color::srgb(0.5, 0.5, 0.5),
        _ => return None,
    })
}

/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgba(r, g, b, a)` (0-255 e alfa
/// 0-1), nomi del tema e alcuni nomi CSS.
pub fn parse_color_with(text: &str, palette: &HashMap<String, Color>) -> Option<Color> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let digits: Vec<u8> = hex.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
        let byte = |hi: u8, lo: u8| f32::from(hi * 16 + lo) / 255.0;
        return Some(match digits.as_slice() {
            [r, g, b] => Color::srgb(byte(*r, *r), byte(*g, *g), byte(*b, *b)),
            [r, g, b, a] => Color::srgba(byte(*r, *r), byte(*g, *g), byte(*b, *b), byte(*a, *a)),
            [r1, r2, g1, g2, b1, b2] => Color::srgb(byte(*r1, *r2), byte(*g1, *g2), byte(*b1, *b2)),
            [r1, r2, g1, g2, b1, b2, a1, a2] => Color::srgba(byte(*r1, *r2), byte(*g1, *g2), byte(*b1, *b2), byte(*a1, *a2)),
            _ => return None,
        });
    }
    if let Some(args) = text.strip_prefix("rgba(").or_else(|| text.strip_prefix("rgb(")).and_then(|t| t.strip_suffix(')')) {
        let parts: Vec<f32> = args.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
        return Some(match parts.as_slice() {
            [r, g, b] => Color::srgb(r / 255.0, g / 255.0, b / 255.0),
            [r, g, b, a] => Color::srgba(r / 255.0, g / 255.0, b / 255.0, *a),
            _ => return None,
        });
    }
    palette.get(text).copied().or_else(|| named_color(text))
}

/// `"1fr 2fr 120px auto"`, `"repeat(3, 1fr)"`, `"min-content"`, `"50%"`.
pub fn parse_tracks(text: &str, sizes: &HashMap<String, f32>) -> Option<Vec<RepeatedGridTrack>> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if let Some(inner) = rest.strip_prefix("repeat(") {
            let close = inner.find(')')?;
            let (count, track) = inner[..close].split_once(',')?;
            let count: u16 = count.trim().parse().ok()?;
            out.push(repeated(count, track.trim(), sizes)?);
            rest = inner[close + 1..].trim_start();
            continue;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        out.push(repeated(1, &rest[..end], sizes)?);
        rest = rest[end..].trim_start();
    }
    (!out.is_empty()).then_some(out)
}

fn repeated(count: u16, track: &str, sizes: &HashMap<String, f32>) -> Option<RepeatedGridTrack> {
    Some(match track {
        "auto" => RepeatedGridTrack::auto(count),
        "min-content" => RepeatedGridTrack::min_content(count),
        "max-content" => RepeatedGridTrack::max_content(count),
        _ => {
            if let Some(fr) = track.strip_suffix("fr") {
                RepeatedGridTrack::fr(count, fr.parse().ok()?)
            } else {
                match parse_val(track, sizes)? {
                    Val::Px(v) => RepeatedGridTrack::px(count, v),
                    Val::Percent(v) => RepeatedGridTrack::percent(count, v),
                    Val::Vw(v) => RepeatedGridTrack::vw(count, v),
                    Val::Vh(v) => RepeatedGridTrack::vh(count, v),
                    Val::Auto => RepeatedGridTrack::auto(count),
                    _ => return None,
                }
            }
        }
    })
}

/// `"auto"`, `"2"`, `"span 2"`, `"1 / 3"`, `"2 / span 2"`.
pub fn parse_placement(text: &str) -> Option<GridPlacement> {
    let text = text.trim();
    if text == "auto" {
        return Some(GridPlacement::auto());
    }
    let span = |t: &str| t.trim().strip_prefix("span").and_then(|n| n.trim().parse::<u16>().ok());
    if let Some((start, end)) = text.split_once('/') {
        let start: i16 = start.trim().parse().ok()?;
        if let Some(span) = span(end) {
            return Some(GridPlacement::start_span(start, span));
        }
        let end: i16 = end.trim().parse().ok()?;
        return Some(GridPlacement::start_end(start, end));
    }
    if let Some(span) = span(text) {
        return Some(GridPlacement::span(span));
    }
    text.parse::<i16>().ok().map(GridPlacement::start)
}

fn align_items(align: model::Align) -> AlignItems {
    match align {
        model::Align::Start => AlignItems::FlexStart,
        model::Align::End => AlignItems::FlexEnd,
        model::Align::Center => AlignItems::Center,
        model::Align::Stretch => AlignItems::Stretch,
        model::Align::Baseline => AlignItems::Baseline,
        model::Align::SpaceBetween | model::Align::SpaceAround | model::Align::SpaceEvenly => AlignItems::Stretch,
    }
}

fn align_self(align: model::Align) -> AlignSelf {
    match align {
        model::Align::Start => AlignSelf::FlexStart,
        model::Align::End => AlignSelf::FlexEnd,
        model::Align::Center => AlignSelf::Center,
        model::Align::Baseline => AlignSelf::Baseline,
        _ => AlignSelf::Stretch,
    }
}

fn justify_content(align: model::Align) -> JustifyContent {
    match align {
        model::Align::Start | model::Align::Baseline => JustifyContent::FlexStart,
        model::Align::End => JustifyContent::FlexEnd,
        model::Align::Center => JustifyContent::Center,
        model::Align::Stretch => JustifyContent::Stretch,
        model::Align::SpaceBetween => JustifyContent::SpaceBetween,
        model::Align::SpaceAround => JustifyContent::SpaceAround,
        model::Align::SpaceEvenly => JustifyContent::SpaceEvenly,
    }
}

/// Il `Node` di uno stile risolto. `hidden` lo toglie dal layout.
pub fn node(style: &Style, ctx: &ThemeCtx, hidden: bool) -> Node {
    let sizes = &ctx.sizes;
    let val = |v: &Option<String>| v.as_deref().and_then(|t| parse_val(t, sizes));
    let mut node = Node::default();
    node.display = match style.display {
        _ if hidden => Display::None,
        Some(model::Display::Grid) => Display::Grid,
        Some(model::Display::None) => Display::None,
        _ => Display::Flex,
    };
    if let Some(direction) = style.direction {
        node.flex_direction = match direction {
            model::Direction::Row => FlexDirection::Row,
            model::Direction::Column => FlexDirection::Column,
            model::Direction::RowReverse => FlexDirection::RowReverse,
            model::Direction::ColumnReverse => FlexDirection::ColumnReverse,
        };
    }
    if style.wrap == Some(true) {
        node.flex_wrap = FlexWrap::Wrap;
    }
    if let Some(justify) = style.justify {
        node.justify_content = justify_content(justify);
    }
    if let Some(align) = style.align {
        node.align_items = align_items(align);
        if matches!(align, model::Align::SpaceBetween | model::Align::SpaceAround | model::Align::SpaceEvenly) {
            node.align_content = match align {
                model::Align::SpaceBetween => AlignContent::SpaceBetween,
                model::Align::SpaceAround => AlignContent::SpaceAround,
                _ => AlignContent::SpaceEvenly,
            };
        }
    }
    if let Some(align) = style.align_self {
        node.align_self = align_self(align);
    }
    if let Some(gap) = style.gap.as_deref().and_then(|t| parse_edges(t, sizes)) {
        // `"righe colonne"` come in CSS; con un valore solo valgono entrambi.
        node.row_gap = gap.top;
        node.column_gap = gap.left;
    }
    if let Some(v) = val(&style.width) {
        node.width = v;
    }
    if let Some(v) = val(&style.height) {
        node.height = v;
    }
    if let Some(v) = val(&style.min_width) {
        node.min_width = v;
    }
    if let Some(v) = val(&style.min_height) {
        node.min_height = v;
    }
    if let Some(v) = val(&style.max_width) {
        node.max_width = v;
    }
    if let Some(v) = val(&style.max_height) {
        node.max_height = v;
    }
    if let Some(r) = style.padding.as_deref().and_then(|t| parse_edges(t, sizes)) {
        node.padding = r;
    }
    if let Some(r) = style.margin.as_deref().and_then(|t| parse_edges(t, sizes)) {
        node.margin = r;
    }
    if let Some(r) = style.border.as_deref().and_then(|t| parse_edges(t, sizes)) {
        node.border = r;
    }
    if let Some(r) = style.radius.as_deref().and_then(|t| parse_radius(t, sizes)) {
        node.border_radius = r;
    }
    if style.position == Some(model::Position::Absolute) {
        node.position_type = PositionType::Absolute;
    }
    if let Some(v) = val(&style.left) {
        node.left = v;
    }
    if let Some(v) = val(&style.right) {
        node.right = v;
    }
    if let Some(v) = val(&style.top) {
        node.top = v;
    }
    if let Some(v) = val(&style.bottom) {
        node.bottom = v;
    }
    if let Some(grow) = style.grow {
        node.flex_grow = grow;
    }
    if let Some(shrink) = style.shrink {
        node.flex_shrink = shrink;
    }
    if let Some(v) = val(&style.basis) {
        node.flex_basis = v;
    }
    if let Some(tracks) = style.columns.as_deref().and_then(|t| parse_tracks(t, sizes)) {
        node.grid_template_columns = tracks;
    }
    if let Some(tracks) = style.rows.as_deref().and_then(|t| parse_tracks(t, sizes)) {
        node.grid_template_rows = tracks;
    }
    if let Some(p) = style.column.as_deref().and_then(parse_placement) {
        node.grid_column = p;
    }
    if let Some(p) = style.row.as_deref().and_then(parse_placement) {
        node.grid_row = p;
    }
    if let Some(overflow) = style.overflow {
        node.overflow = match overflow {
            model::Overflow::Visible => Overflow::visible(),
            model::Overflow::Clip => Overflow::clip(),
            model::Overflow::Scroll => Overflow::scroll_y(),
            model::Overflow::ScrollX => Overflow::scroll_x(),
        };
    }
    node
}

/// Le parti visive di uno stile (fuori dal layout).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Visuals {
    pub background: Color,
    pub border: Color,
    pub outline: Option<(Color, Val)>,
    pub color: Color,
    pub accent: Color,
    pub track: Color,
    pub font: Option<Handle<Font>>,
    pub font_size: f32,
    pub justify: Justify,
    pub z: Option<i32>,
}

pub fn visuals(style: &Style, ctx: &ThemeCtx) -> Visuals {
    let color = |v: &Option<String>| v.as_deref().and_then(|t| ctx.color(t));
    Visuals {
        background: color(&style.background).unwrap_or(Color::NONE),
        border: color(&style.border_color).unwrap_or(Color::NONE),
        outline: color(&style.outline).map(|c| {
            (c, style.outline_width.as_deref().and_then(|t| ctx.val(t)).unwrap_or(Val::Px(2.0)))
        }),
        color: color(&style.color).unwrap_or(Color::WHITE),
        accent: color(&style.accent).unwrap_or(Color::srgb(1.0, 0.85, 0.3)),
        track: color(&style.track).unwrap_or(Color::srgba(1.0, 1.0, 1.0, 0.15)),
        font: ctx.font(style.font.as_deref()),
        font_size: style.font_size.unwrap_or(18.0),
        justify: match style.text_align {
            Some(model::TextAlign::Center) => Justify::Center,
            Some(model::TextAlign::Right) => Justify::Right,
            _ => Justify::Left,
        },
        z: style.z,
    }
}

impl Visuals {
    pub fn text_font(&self) -> TextFont {
        let mut font = TextFont::from_font_size(FontSize::Px(self.font_size));
        if let Some(handle) = &self.font {
            font.font = handle.clone().into();
        }
        font
    }

    pub fn text_layout(&self) -> TextLayout {
        TextLayout::new(self.justify, LineBreak::WordBoundary)
    }
}

/// Condiviso fra i widget di un albero.
pub type SharedTheme = Arc<ThemeCtx>;

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes() -> HashMap<String, f32> {
        HashMap::from([("m".to_owned(), 8.0)])
    }

    #[test]
    fn sizes_parse() {
        let s = sizes();
        assert_eq!(parse_val("12px", &s), Some(Val::Px(12.0)));
        assert_eq!(parse_val("12", &s), Some(Val::Px(12.0)));
        assert_eq!(parse_val("50%", &s), Some(Val::Percent(50.0)));
        assert_eq!(parse_val("10vw", &s), Some(Val::Vw(10.0)));
        assert_eq!(parse_val("auto", &s), Some(Val::Auto));
        assert_eq!(parse_val("$m", &s), Some(Val::Px(8.0)));
        assert_eq!(parse_val("-4px", &s), Some(Val::Px(-4.0)));
        assert_eq!(parse_val("12pt", &s), None);
        assert_eq!(parse_val("$missing", &s), None);
        let edges = parse_edges("8px 16px", &s).unwrap();
        assert_eq!((edges.top, edges.left), (Val::Px(8.0), Val::Px(16.0)));
        let edges = parse_edges("1 2 3 4", &s).unwrap();
        assert_eq!((edges.top, edges.right, edges.bottom, edges.left), (Val::Px(1.0), Val::Px(2.0), Val::Px(3.0), Val::Px(4.0)));
    }

    #[test]
    fn colors_parse() {
        let palette = HashMap::from([("accent".to_owned(), Color::srgb(1.0, 0.0, 0.0))]);
        assert_eq!(parse_color_with("#ff0000", &palette), Some(Color::srgb(1.0, 0.0, 0.0)));
        assert_eq!(parse_color_with("#f00", &palette), Some(Color::srgb(1.0, 0.0, 0.0)));
        assert_eq!(parse_color_with("#ff000080", &palette).map(|c| (c.alpha() * 255.0).round()), Some(128.0));
        assert_eq!(parse_color_with("accent", &palette), Some(Color::srgb(1.0, 0.0, 0.0)));
        assert_eq!(parse_color_with("transparent", &palette), Some(Color::NONE));
        assert_eq!(parse_color_with("rgba(255, 0, 0, 0.5)", &palette), Some(Color::srgba(1.0, 0.0, 0.0, 0.5)));
        assert_eq!(parse_color_with("#ggg", &palette), None);
        assert_eq!(parse_color_with("nope", &palette), None);
    }

    #[test]
    fn grids_parse() {
        let s = sizes();
        assert_eq!(parse_tracks("1fr 2fr 120px auto", &s).unwrap().len(), 4);
        assert_eq!(parse_tracks("repeat(3, 1fr) 100px", &s).unwrap().len(), 2);
        assert!(parse_tracks("1fr bogus", &s).is_none());
        assert_eq!(parse_placement("span 2"), Some(GridPlacement::span(2)));
        assert_eq!(parse_placement("1 / 3"), Some(GridPlacement::start_end(1, 3)));
        assert_eq!(parse_placement("2 / span 2"), Some(GridPlacement::start_span(2, 2)));
        assert_eq!(parse_placement("3"), Some(GridPlacement::start(3)));
        assert_eq!(parse_placement("x"), None);
    }
}
