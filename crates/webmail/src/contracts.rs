use schemars::{Schema, schema_for};

use crate::http::wire::{
    Act, Changes, Contents, Event, Failure, Folders, Letters, Me, NewUpload, Quote, Send, Sent,
    SignIn, Upload,
};

pub fn schemas() -> [(&'static str, Schema); 14] {
    [
        ("Act", schema_for!(Act)),
        ("Changes", schema_for!(Changes)),
        ("Contents", schema_for!(Contents)),
        ("Event", schema_for!(Event)),
        ("Failure", schema_for!(Failure)),
        ("Folders", schema_for!(Folders)),
        ("Letters", schema_for!(Letters)),
        ("Me", schema_for!(Me)),
        ("NewUpload", schema_for!(NewUpload)),
        ("Quote", schema_for!(Quote)),
        ("Send", schema_for!(Send)),
        ("Sent", schema_for!(Sent)),
        ("SignIn", schema_for!(SignIn)),
        ("Upload", schema_for!(Upload)),
    ]
}
