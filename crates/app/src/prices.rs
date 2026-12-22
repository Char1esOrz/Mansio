//! The user's own prices for models, in `prices.json` in the data folder.

use std::path::PathBuf;

use mansio_agents::pricing::OwnPrices;

use crate::settings;

const FILE_NAME: &str = "prices.json";

const TEMPLATE: &str = "{\n}\n";

fn file_path() -> PathBuf {
    settings::data_dir().join(FILE_NAME)
}

pub(crate) fn ensure_file() -> std::io::Result<PathBuf> {
    let path = file_path();
    if !path.exists() {
        std::fs::create_dir_all(settings::data_dir())?;
        std::fs::write(&path, TEMPLATE)?;
    }
    Ok(path)
}

/// The prices, or what is wrong with the file.
pub(crate) fn load() -> Result<OwnPrices, String> {
    match std::fs::read_to_string(file_path()) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| error.to_string()),
        Err(_) => Ok(OwnPrices::new()),
    }
}
