pub use frontide_net_client::{
    LocalPlayer, NetConfig, NetReadyState, NetSnapshotReady as SnapshotEvent,
};
pub use frontide_orders::PlayerId;

use bevy::prelude::*;
use frontide_net_client::{
    CommandCodec, FrontideNetClientPlugin, NetClientMode, NetClientSettings,
};
use frontide_render::SnapshotInbox;

use crate::{
    command_codec, commands::TowerDefenseCommand, constants::SIM_TICKS_PER_SECOND, net_snapshot,
};

pub(crate) type PendingNetworkCommands =
    frontide_net_client::PendingNetworkCommands<TowerDefenseCommand>;
pub type ClientConfig = NetClientSettings;

pub fn configure_multiplayer(app: &mut App) {
    let mode = NetClientSettings::from_env("FRONTIDE_TD_NET")
        .map(|option| {
            option
                .map(|mut settings| {
                    settings.sim_tick_rate = SIM_TICKS_PER_SECOND as u16;
                    NetClientMode::Client(settings)
                })
                .unwrap_or(NetClientMode::Offline)
        })
        .unwrap_or(NetClientMode::Offline);

    let codec = CommandCodec::new(
        |command: &TowerDefenseCommand| {
            command_codec::encode(command).map_err(|err| err.to_string())
        },
        |payload: &[u8]| command_codec::decode(payload).map_err(|err| err.to_string()),
    );

    app.add_plugins(
        FrontideNetClientPlugin::new(mode, codec).with_local_player(PlayerId::default()),
    );

    app.add_systems(Update, handle_net_snapshots);
}

fn handle_net_snapshots(
    mut events: EventReader<SnapshotEvent>,
    inbox: Option<ResMut<SnapshotInbox>>,
) {
    let Some(mut inbox) = inbox else {
        return;
    };
    for event in events.read() {
        if let Some(snapshot) = net_snapshot::decode_frame(&event.payload, event.base_tick) {
            inbox.push(snapshot);
        }
    }
}

pub fn shared_sim_ready(config: Res<NetConfig>, ready_state: Option<Res<NetReadyState>>) -> bool {
    if !config.is_client() {
        return true;
    }
    ready_state.map(|state| state.running()).unwrap_or(false)
}

pub fn offline_config() -> NetConfig {
    NetConfig::offline::<TowerDefenseCommand>()
}

pub fn client_config(settings: &NetClientSettings) -> NetConfig {
    NetConfig::client::<TowerDefenseCommand>(settings)
}
