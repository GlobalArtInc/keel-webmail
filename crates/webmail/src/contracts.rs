use schemars::{Schema, schema_for};

use crate::http::wire::{Act, Changes, Event, Failure, Folders, Letters, Me, SignIn};

pub fn schemas() -> [(&'static str, Schema); 8] {
    [
        ("Act", schema_for!(Act)),
        ("Changes", schema_for!(Changes)),
        ("Event", schema_for!(Event)),
        ("Failure", schema_for!(Failure)),
        ("Folders", schema_for!(Folders)),
        ("Letters", schema_for!(Letters)),
        ("Me", schema_for!(Me)),
        ("SignIn", schema_for!(SignIn)),
    ]
}
