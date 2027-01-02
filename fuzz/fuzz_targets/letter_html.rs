#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|html: &str| keel_webmail::fuzzing::letter_html(html));
