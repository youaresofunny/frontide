use bincode::Options;

use crate::commands::TowerDefenseCommand;

pub(crate) fn encode(command: &TowerDefenseCommand) -> Result<Vec<u8>, bincode::Error> {
    options().serialize(command)
}

pub(crate) fn decode(payload: &[u8]) -> Result<TowerDefenseCommand, bincode::Error> {
    options().deserialize(payload)
}

fn options() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
}
