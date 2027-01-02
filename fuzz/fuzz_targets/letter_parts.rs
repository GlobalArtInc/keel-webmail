#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| keel_webmail::fuzzing::letter_parts(bytes));
