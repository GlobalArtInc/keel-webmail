#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| keel_webmail::fuzzing::folder_name(text));
