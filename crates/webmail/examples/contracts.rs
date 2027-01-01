use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(std::env::args_os().nth(1).ok_or("usage: contracts <dir>")?);
    for (name, schema) in keel_webmail::contracts::schemas() {
        let text = serde_json::to_string_pretty(&schema)?;
        std::fs::write(out.join(format!("{name}.json")), format!("{text}\n"))?;
    }
    Ok(())
}
