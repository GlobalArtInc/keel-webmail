use std::ops::Range;

use super::links::attribute;
use super::style::font_size;
use crate::source::is_hidden;

pub(super) const BREAK: char = '\u{b}';
pub(super) const DOTS: [char; 4] = ['\u{2024}', '\u{3002}', '\u{ff0e}', '\u{ff61}'];
const BODY: f32 = 14.0;
const TEXT_MAX: usize = 4096;
const BESIDE_MAX: usize = 300;
const SIZES_MAX: usize = 16;
const SIZE_MAX: f32 = 10_000.0;
const EMPTY: [&str; 5] = ["br", "col", "hr", "img", "wbr"];
const WITHIN_A_LINE: [&str; 30] = [
    "a", "abbr", "b", "bdi", "bdo", "big", "cite", "code", "del", "dfn", "em", "font", "i", "img",
    "ins", "kbd", "mark", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup",
    "tt", "u", "var", "wbr",
];
const SCALES: [(&str, f32); 9] = [
    ("big", 1.2),
    ("h1", 2.0),
    ("h2", 1.5),
    ("h3", 1.17),
    ("h5", 0.83),
    ("h6", 0.67),
    ("small", 0.83),
    ("sub", 0.83),
    ("sup", 0.83),
];
const FONTS: [f32; 7] = [10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0];
const FONT: usize = 3;

struct Run {
    end: usize,
    size: f32,
}

#[derive(Default)]
pub(super) struct Visible {
    sizes: Vec<f32>,
    text: String,
    runs: Vec<Run>,
}

impl Visible {
    pub(super) fn enter(&mut self, name: &str, tag: &str) {
        self.part(name);
        if EMPTY.contains(&name) {
            return;
        }
        let around = self.size();
        let scale = SCALES.iter().find(|(own, _)| *own == name);
        let mut size = around * scale.map_or(1.0, |(_, scale)| *scale);
        if name == "font" {
            size = attribute(tag, "size")
                .and_then(|own| font(&own))
                .unwrap_or(size);
        }
        let style = attribute(tag, "style");
        size = style
            .and_then(|own| font_size(&own, around))
            .unwrap_or(size);
        self.sizes.push(size.min(SIZE_MAX));
    }

    pub(super) fn leave(&mut self, name: &str) {
        self.sizes.pop();
        self.part(name);
    }

    pub(super) fn add(&mut self, text: &str) {
        self.push(text, self.size());
    }

    pub(super) fn here(&self) -> usize {
        self.runs.len()
    }

    pub(super) fn of(&self, link: Range<usize>) -> Option<Vec<String>> {
        if self.start(link.end) - self.start(link.start) > TEXT_MAX {
            return None;
        }
        let runs = self.runs[link.clone()].iter().map(|run| run.size);
        let mut sizes: Vec<f32> = runs.filter(|size| size.is_finite()).collect();
        sizes.sort_by(f32::total_cmp);
        sizes.dedup();
        let without_smaller = |least: f32| -> String {
            let before = (0..link.start).rev();
            let before = before.flat_map(|run| self.run(run, least).chars().rev());
            let mut seen: Vec<char> = touching(before).collect();
            seen.reverse();
            seen.extend(link.clone().flat_map(|run| self.run(run, least).chars()));
            let after = link.end..self.runs.len();
            seen.extend(touching(after.flat_map(|run| self.run(run, least).chars())));
            seen.into_iter().collect()
        };
        (sizes.len() <= SIZES_MAX).then(|| sizes.into_iter().map(without_smaller).collect())
    }

    fn part(&mut self, name: &str) {
        if !WITHIN_A_LINE.contains(&name) {
            self.push(BREAK.encode_utf8(&mut [0; 4]), f32::INFINITY);
        }
    }

    fn push(&mut self, text: &str, size: f32) {
        if !text.is_empty() {
            self.text.push_str(text);
            let end = self.text.len();
            self.runs.push(Run { end, size });
        }
    }

    fn start(&self, run: usize) -> usize {
        let before = run.checked_sub(1);
        before.map_or(0, |before| self.runs[before].end)
    }

    fn run(&self, run: usize, least: f32) -> &str {
        let Run { end, size } = self.runs[run];
        match size >= least {
            true => &self.text[self.start(run)..end],
            false => "",
        }
    }

    fn size(&self) -> f32 {
        self.sizes.last().copied().unwrap_or(BODY)
    }
}

fn touching(marks: impl Iterator<Item = char>) -> impl Iterator<Item = char> {
    marks
        .filter(|mark| !is_unseen(*mark) && !is_narrow(*mark))
        .take_while(|mark| is_of_address(*mark))
        .take(BESIDE_MAX)
}

pub(super) fn is_of_address(mark: char) -> bool {
    mark.is_alphanumeric() || ".-_@+".contains(mark) || DOTS.contains(&mark)
}

pub(super) fn is_unseen(mark: char) -> bool {
    is_hidden(mark)
        || mark.is_control() && !mark.is_whitespace()
        || matches!(
            mark,
            '\u{ad}'
                | '\u{34f}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{2061}'..='\u{206f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

pub(super) fn is_narrow(mark: char) -> bool {
    matches!(mark, '\u{2004}'..='\u{200a}' | '\u{202f}' | '\u{205f}')
}

fn font(size: &str) -> Option<f32> {
    let size = size.trim();
    let digits = size.strip_prefix(['+', '-']).unwrap_or(size);
    let end = digits.find(|mark: char| !mark.is_ascii_digit());
    let step: usize = digits[..end.unwrap_or(digits.len())].parse().ok()?;
    let step = match size.chars().next() {
        Some('+') => FONT.saturating_add(step),
        Some('-') => FONT.saturating_sub(step),
        _ => step,
    };
    FONTS.get(step.clamp(1, FONTS.len()) - 1).copied()
}

#[cfg(test)]
mod tests {
    use super::super::links::with_real_addresses;
    use super::*;

    #[test]
    fn the_size_of_a_font_is_a_step_or_counted_from_the_third() {
        for (size, wanted) in [
            ("1", Some(10.0)),
            (" 7px", Some(48.0)),
            ("+1", Some(18.0)),
            ("-2", Some(10.0)),
            ("-9", Some(10.0)),
            ("+99999", Some(48.0)),
            ("big", None),
            ("", None),
        ] {
            assert_eq!(font(size), wanted, "{size}");
        }
    }

    #[test]
    fn a_size_that_grows_without_end_hides_no_address() {
        let link = "<a href=\"https://evil.example/\">bank<small> </small>.example</a>";
        for name in ["big", "h1"] {
            let (open, close) = (format!("<{name}>"), format!("</{name}>"));
            let html = format!("{}{link}{}", open.repeat(600), close.repeat(600));
            let noted = with_real_addresses(&html);
            assert!(noted.contains("evil.example</span>"), "{name}");
        }
    }
}
