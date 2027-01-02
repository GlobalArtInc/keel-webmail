use super::links::attribute;
use super::style::font_size;

const BODY: f32 = 14.0;
const TEXT_MAX: usize = 4096;
const SIZES_MAX: usize = 16;
const EMPTY: [&str; 5] = ["br", "col", "hr", "img", "wbr"];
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

struct Run {
    text: String,
    size: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Place {
    run: usize,
    length: usize,
}

#[derive(Default)]
pub(super) struct Visible {
    sizes: Vec<f32>,
    runs: Vec<Run>,
    length: usize,
}

impl Visible {
    pub(super) fn enter(&mut self, name: &str, tag: &str) {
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
        self.sizes.push(size);
    }

    pub(super) fn leave(&mut self) {
        self.sizes.pop();
    }

    pub(super) fn add(&mut self, text: String) {
        if !text.is_empty() {
            self.length += text.len();
            let size = self.size();
            self.runs.push(Run { text, size });
        }
    }

    pub(super) fn here(&self) -> Place {
        Place {
            run: self.runs.len(),
            length: self.length,
        }
    }

    pub(super) fn forget(&mut self) {
        self.runs.clear();
        self.length = 0;
    }

    pub(super) fn since(&self, place: Place) -> Option<Vec<String>> {
        if self.length - place.length > TEXT_MAX {
            return None;
        }
        let runs = self.runs.get(place.run..).unwrap_or_default();
        let mut sizes: Vec<f32> = runs.iter().map(|run| run.size).collect();
        sizes.sort_by(f32::total_cmp);
        sizes.dedup();
        let without_smaller = |least: f32| {
            let seen = runs.iter().filter(|run| run.size >= least);
            seen.map(|run| run.text.as_str()).collect()
        };
        (sizes.len() <= SIZES_MAX).then(|| sizes.into_iter().map(without_smaller).collect())
    }

    fn size(&self) -> f32 {
        self.sizes.last().copied().unwrap_or(BODY)
    }
}

fn font(size: &str) -> Option<f32> {
    let digits = size
        .trim()
        .trim_end_matches(|mark: char| !mark.is_ascii_digit());
    let step: usize = digits.parse().ok()?;
    FONTS.get(step.clamp(1, FONTS.len()) - 1).copied()
}
