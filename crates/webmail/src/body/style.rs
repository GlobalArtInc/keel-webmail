const PROPERTIES: [&str; 42] = [
    "background-color",
    "border",
    "border-bottom",
    "border-bottom-color",
    "border-bottom-style",
    "border-bottom-width",
    "border-collapse",
    "border-color",
    "border-left",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-radius",
    "border-right",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-spacing",
    "border-style",
    "border-top",
    "border-top-color",
    "border-top-style",
    "border-top-width",
    "border-width",
    "color",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "letter-spacing",
    "line-height",
    "margin",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "max-width",
    "min-width",
    "text-align",
    "text-decoration",
    "vertical-align",
    "width",
];
const PADDINGS: [&str; 5] = [
    "padding",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
];
const COLORS: [&str; 4] = ["rgb", "rgba", "hsl", "hsla"];
const UNITS: [&str; 12] = [
    "", "%", "px", "pt", "pc", "em", "rem", "ex", "ch", "cm", "mm", "in",
];
const VALUE_MAX: usize = 500;
const COLOR_MAX: usize = 30;
const NAMED_SIZES: [(&str, f32); 8] = [
    ("xx-small", 9.0),
    ("x-small", 10.0),
    ("small", 13.0),
    ("medium", 16.0),
    ("large", 18.0),
    ("x-large", 24.0),
    ("xx-large", 32.0),
    ("xxx-large", 48.0),
];
const LENGTHS: [(&str, f32); 7] = [
    ("px", 1.0),
    ("pt", 4.0 / 3.0),
    ("pc", 16.0),
    ("in", 96.0),
    ("cm", 96.0 / 2.54),
    ("mm", 9.6 / 2.54),
    ("rem", 16.0),
];
const SHARES: [(&str, f32); 2] = [("em", 1.0), ("%", 0.01)];
const SIZE_MAX: f32 = 10_000.0;
const NUMBER_MAX: f32 = 1e30;

pub(super) fn properties() -> impl Iterator<Item = &'static str> {
    PROPERTIES.into_iter().chain(PADDINGS)
}

pub(super) fn kept(style: &str) -> Option<String> {
    let kept: String = declarations(style).filter_map(declaration).collect();
    (!kept.is_empty()).then_some(kept)
}

fn declarations(style: &str) -> impl Iterator<Item = &str> {
    let mut quote = None;
    let mut depth = 0_usize;
    style.split(move |mark: char| {
        match (quote, mark) {
            (Some(open), _) if open == mark => quote = None,
            (None, '"' | '\'') => quote = Some(mark),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            _ => {}
        }
        mark == ';' && quote.is_none() && depth == 0
    })
}

fn declaration(text: &str) -> Option<String> {
    let (name, value) = text.split_once(':')?;
    let name = name.trim().to_ascii_lowercase();
    let value = value.replace(['\t', '\r', '\n'], " ");
    let value = without_importance(value.trim());
    if !is_plain(value) {
        return None;
    }
    let name = match name.as_str() {
        "background" | "background-color" if is_color(value) => "background-color",
        "background-color" => return None,
        "font" => return font(value),
        "font-size" if size(value, 1.0).is_none() => return None,
        _ => properties().find(|own| *own == name)?,
    };
    Some(format!("{name}:{value};"))
}

fn font(value: &str) -> Option<String> {
    let value = value.replace(" /", "/").replace("/ ", "/");
    let mut rest = value.as_str();
    let mut kept = String::new();
    loop {
        let (word, after) = rest.trim_start().split_once(' ')?;
        let (word, height) = match word.split_once('/') {
            Some((word, height)) => (word, Some(height)),
            None => (word, None),
        };
        if size(word, 1.0).is_some() {
            kept.push_str(&format!("font-size:{word};"));
            if let Some(height) = height {
                kept.push_str(&format!("line-height:{height};"));
            }
            kept.push_str(&format!("font-family:{};", after.trim()));
            return Some(kept);
        }
        match word.to_ascii_lowercase().as_str() {
            "italic" | "oblique" => kept.push_str("font-style:italic;"),
            "bold" | "bolder" | "lighter" => kept.push_str(&format!("font-weight:{word};")),
            own if own.parse::<u16>().is_ok() => kept.push_str(&format!("font-weight:{word};")),
            _ => {}
        }
        rest = after;
    }
}

pub(super) fn font_size(style: &str, around: f32) -> Option<f32> {
    let own = declarations(style).filter_map(|one| one.split_once(':'));
    let last = own.filter(|(name, _)| name.trim() == "font-size").last();
    size(last?.1.trim(), around)
}

fn size(word: &str, around: f32) -> Option<f32> {
    let word = word.to_ascii_lowercase();
    let scale = |units: &[(&str, f32)], unit: &str| {
        let found = units.iter().find(|(own, _)| *own == unit);
        found.map(|(_, scale)| *scale)
    };
    match word.as_str() {
        "smaller" => return Some(around * 0.83),
        "larger" => return Some((around * 1.2).min(SIZE_MAX)),
        _ => {}
    }
    if let Some(size) = scale(&NAMED_SIZES, &word) {
        return Some(size);
    }
    let number = word.strip_prefix('+').unwrap_or(&word);
    let end = number.find(|mark: char| !mark.is_ascii_digit() && mark != '.');
    let (number, unit) = number.split_at(end.unwrap_or(number.len()));
    let is_number = number.ends_with(|mark: char| mark.is_ascii_digit());
    let number: f32 = number.parse().ok().filter(|_| is_number)?;
    let scale = match scale(&LENGTHS, unit) {
        Some(scale) => scale,
        None if unit.is_empty() && number == 0.0 => 0.0,
        None => scale(&SHARES, unit)? * around,
    };
    Some((number.min(NUMBER_MAX) * scale).min(SIZE_MAX))
}

pub(super) fn is_color(value: &str) -> bool {
    let is_inside = |mark: char| mark.is_ascii_digit() || " .,%/".contains(mark);
    if let Some(digits) = value.strip_prefix('#') {
        return matches!(digits.len(), 3 | 4 | 6 | 8) && is_hexadecimal(digits);
    }
    match value.split_once('(') {
        Some((name, rest)) => {
            let inside = rest.strip_suffix(')');
            COLORS.iter().any(|one| one.eq_ignore_ascii_case(name))
                && inside.is_some_and(|inside| inside.chars().all(is_inside))
        }
        None => is_named_color(value),
    }
}

pub(super) fn is_color_of_an_attribute(value: &str) -> bool {
    let digits = value.strip_prefix('#').unwrap_or(value);
    matches!(digits.len(), 3 | 6) && is_hexadecimal(digits) || is_named_color(value)
}

fn is_hexadecimal(digits: &str) -> bool {
    digits.bytes().all(|digit| digit.is_ascii_hexdigit())
}

fn is_named_color(value: &str) -> bool {
    (1..=COLOR_MAX).contains(&value.len()) && value.bytes().all(|mark| mark.is_ascii_alphabetic())
}

fn without_importance(value: &str) -> &str {
    let Some((before, after)) = value.rsplit_once('!') else {
        return value;
    };
    match after.trim().eq_ignore_ascii_case("important") {
        true => before.trim_end(),
        false => value,
    }
}

fn is_plain(value: &str) -> bool {
    let is_allowed = |mark: char| mark.is_ascii_alphanumeric() || " #%()'\"+,-./_".contains(mark);
    if value.is_empty() || value.len() > VALUE_MAX || !value.chars().all(is_allowed) {
        return false;
    }
    let Some(open) = without_quoted(value) else {
        return false;
    };
    let mut calls = open.split('(');
    calls.next_back();
    let is_color = |before: &str| {
        let name = before.rsplit([' ', ',', '/', '(', ')']).next();
        name.is_some_and(|name| COLORS.iter().any(|one| one.eq_ignore_ascii_case(name)))
    };
    calls.all(is_color) && open.split([' ', ',', '/', '(', ')']).all(is_word)
}

fn without_quoted(value: &str) -> Option<String> {
    let mut quote = None;
    let mut open = String::with_capacity(value.len());
    for mark in value.chars() {
        match (quote, mark) {
            (Some(own), _) if own == mark => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(mark),
            (None, _) => open.push(mark),
        }
    }
    quote.is_none().then_some(open)
}

fn is_word(word: &str) -> bool {
    let is_number =
        |text: &str| text.starts_with(|mark: char| mark.is_ascii_digit() || mark == '.');
    if word.strip_prefix('-').is_some_and(is_number) {
        return false;
    }
    let number = word.strip_prefix('+').unwrap_or(word);
    if !is_number(number) {
        return true;
    }
    let unit = number.trim_start_matches(|mark: char| mark.is_ascii_digit() || mark == '.');
    UNITS.iter().any(|one| one.eq_ignore_ascii_case(unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_look_of_a_text_is_kept() {
        for (sent, kept_as) in [
            ("color: red", "color:red;"),
            ("COLOR:#FFF;Font-Size:12PX", "color:#FFF;font-size:12PX;"),
            (
                "font-family: 'Segoe UI', \"Helvetica Neue\", sans-serif !important",
                "font-family:'Segoe UI', \"Helvetica Neue\", sans-serif;",
            ),
            (
                "border:1px solid rgba(0, 0, 0, .5);padding:0 5%",
                "border:1px solid rgba(0, 0, 0, .5);padding:0 5%;",
            ),
            (
                "font: italic bold 12px/1.5\n Arial, 'A B'",
                "font-style:italic;font-weight:bold;font-size:12px;line-height:1.5;\
                 font-family:Arial, 'A B';",
            ),
            (
                "font:700 1em / 2 a",
                "font-weight:700;font-size:1em;line-height:2;font-family:a;",
            ),
            ("background-color:#102030", "background-color:#102030;"),
            (
                "background: RGB(0, 0, 0) !important;color:white",
                "background-color:RGB(0, 0, 0);color:white;",
            ),
        ] {
            assert_eq!(kept(sent).as_deref(), Some(kept_as));
        }
    }

    #[test]
    fn what_loads_moves_or_covers_is_left_out() {
        for sent in [
            "",
            "position:fixed",
            "position:absolute;top:0",
            "display:none",
            "height:100%;min-height:100vh",
            "background:red url(https://evil.example/a.png)",
            "background:linear-gradient(red, blue)",
            "background-color:url(https://evil.example/a.png)",
            "background-color:rgb(0,0,0) url(a)",
            "background-color:#12345",
            "background-color:rgb(var(--a))",
            "font:inherit",
            "font:0",
            "font-size:12",
            "font-size:1.px",
            "font-size:1.2.3px",
            "font-size:inherit",
            "background-image:url(https://evil.example/a.png)",
            "color:url(https://evil.example/a)",
            "width:URL (https://evil.example/a)",
            "width:\\75rl(https://evil.example/a)",
            "width:u/**/rl(a)",
            "color:expression(alert(1))",
            "width:image-set('a' 1x)",
            "width:calc(100% + 1px)",
            "width:var(--a)",
            "margin:-20px",
            "margin:0 -.5em",
            "width:100vw",
            "padding:50vh 0",
            "font-family:'a",
            "font-family:\"a;color:red",
            "color:red}body{color:blue",
            "--a:red",
            "color",
            "color:",
            "color:red!ie",
        ] {
            assert_eq!(kept(sent), None, "{sent}");
        }
    }

    #[test]
    fn a_bad_declaration_does_not_take_its_neighbours() {
        let sent = "background:url(data:image/png;base64,AAAA);color:red;width:';';position:fixed;margin:0";
        assert_eq!(kept(sent).as_deref(), Some("color:red;margin:0;"));
    }

    #[test]
    fn the_size_of_a_text_is_understood_as_the_browser_does() {
        for (style, wanted) in [
            ("color:red;font-size:12px", Some(12.0)),
            ("font-size:12px;font-size:0", Some(0.0)),
            ("font-size:50%", Some(10.0)),
            ("font-size:.1em;color:red", Some(2.0)),
            ("font-size:12pt", Some(16.0)),
            ("font-size:Medium", Some(16.0)),
            ("font-size:99999999px", Some(SIZE_MAX)),
            ("color:red", None),
        ] {
            let size = font_size(style, 20.0);
            assert_eq!(size.map(f32::round), wanted, "{style}");
        }
    }

    #[test]
    fn a_number_without_end_keeps_nothing_at_nothing() {
        let digits = "9".repeat(400);
        for unit in ["em", "%"] {
            let style = format!("font-size:{digits}{unit}");
            assert_eq!(font_size(&style, 0.0), Some(0.0), "{unit}");
            assert_eq!(font_size(&style, 20.0), Some(SIZE_MAX), "{unit}");
        }
    }
}
