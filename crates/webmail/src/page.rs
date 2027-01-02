use std::borrow::Cow;

use rust_embed::RustEmbed;

pub(crate) type Files = fn(&str) -> Option<Cow<'static, [u8]>>;

#[derive(RustEmbed)]
#[folder = "page"]
struct Page;

pub(crate) fn built_in(name: &str) -> Option<Cow<'static, [u8]>> {
    Page::get(name).map(|file| file.data)
}

pub fn has_page() -> bool {
    built_in("index.html").is_some()
}
