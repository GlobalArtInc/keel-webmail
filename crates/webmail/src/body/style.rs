const PROPERTIES: [&str; 42] = [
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
    "font",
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
    let is_kept = properties().any(|own| own == name) && is_plain(value);
    is_kept.then(|| format!("{name}:{value};"))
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
            ("font: 12px/1.5\n Arial", "font:12px/1.5  Arial;"),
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
            "background:red",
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
}
