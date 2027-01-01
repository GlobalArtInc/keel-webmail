use schemars::{Schema, schema_for};

use crate::http::wire::{Failure, Me, SignIn};

pub fn schemas() -> [(&'static str, Schema); 3] {
    [
        ("Failure", schema_for!(Failure)),
        ("Me", schema_for!(Me)),
        ("SignIn", schema_for!(SignIn)),
    ]
}
