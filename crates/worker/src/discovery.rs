//! Minimal PnP discovery encoder for `RGP1` op 1 inside `rigpanel-worker.exe`.

use rigpanel_devices::UsbId;
use rigpanel_plugin_host::MAX_REPLY_BYTES;
use rigpanel_plugin_host::protocol::DiscoveryEvidence;
use rigpanel_plugin_package::loader;
use serde::Serialize;
use std::path::Path;

const DISCOVERY_VERSION: u8 = 1;

#[derive(Clone, Serialize)]
struct ConnectedModel {
    count: usize,
    epoch: Option<DiscoveryEvidence>,
}

#[derive(Serialize)]
struct Discovery {
    version: u8,
    models: Vec<ConnectedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    external: Vec<(u16, u16, ConnectedModel)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    connected_models: Vec<(u16, u16)>,
}

pub(crate) fn discover(plugins_dir: &Path) -> Result<String, String> {
    let mut external_models = loader::scan_control_plane(plugins_dir)
        .map(|scan| {
            scan.packages
                .into_iter()
                .flat_map(|package| {
                    package
                        .manifest()
                        .usb_matches()
                        .map(|item| item.usb())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<UsbId>>()
        })
        .unwrap_or_default();
    external_models.sort_unstable();
    external_models.dedup();

    let (presence, present_models) =
        rigpanel_devices::usb_presence_and_models(&external_models).map_err(|_| String::new())?;

    let mut discovery = Discovery {
        version: DISCOVERY_VERSION,
        models: Vec::new(),
        external: external_models
            .iter()
            .zip(presence)
            .map(|(id, model)| {
                let epoch = model
                    .evidence
                    .map(|ev| DiscoveryEvidence {
                        power: ev.power,
                        arrivals: ev.arrivals,
                    })
                    .filter(|ev| ev.valid_for(model.count));
                (
                    id.vid,
                    id.pid,
                    ConnectedModel {
                        count: model.count,
                        epoch,
                    },
                )
            })
            .collect(),
        connected_models: present_models
            .into_iter()
            .take(256)
            .map(|id| (id.vid, id.pid))
            .collect(),
    };

    let recommendations = std::mem::take(&mut discovery.connected_models);
    let encode = |value: &Discovery| serde_json::to_string(value).map_err(|_| String::new());
    let mut wire = encode(&discovery)?;
    if wire.len() > MAX_REPLY_BYTES {
        for (_, _, model) in &mut discovery.external {
            model.epoch = None;
        }
        wire = encode(&discovery)?;
    }
    discovery.connected_models = recommendations;
    let with_recommendations = encode(&discovery)?;
    if with_recommendations.len() <= MAX_REPLY_BYTES {
        Ok(with_recommendations)
    } else {
        Ok(wire)
    }
}
