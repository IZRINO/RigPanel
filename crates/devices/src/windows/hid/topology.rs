//! Observe connection generations without opening a HID device.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::{
    Attachment, HidQueryError, arrival, composite_interface_id, has_interface_id, parent,
    power_generation, proven_parent, visit_hid_interfaces,
};
use crate::HidTopologyRequest;

const MAX_COLLECTIONS_PER_INTERFACE: usize = 64;

pub(crate) fn hid_collection_topologies(
    requests: &[HidTopologyRequest],
) -> Vec<Option<Vec<[u64; 8]>>> {
    if requests.is_empty() {
        return Vec::new();
    }
    collect(requests).unwrap_or_else(|_| vec![None; requests.len()])
}

fn collect(requests: &[HidTopologyRequest]) -> Result<Vec<Option<Vec<[u64; 8]>>>, HidQueryError> {
    let power = power_generation()?;
    let mut owners = BTreeMap::<_, Vec<_>>::new();
    let mut found = vec![None; requests.len()];
    for (index, request) in requests.iter().enumerate() {
        if request.power != power || arrival(request.owner.0).ok() != Some(request.owner.1) {
            continue;
        }
        let interface_id = composite_interface_id(request.model, request.interface_number);
        owners
            .entry(request.owner.0)
            .or_default()
            .push((index, interface_id));
        found[index] = Some(Vec::new());
    }
    if !owners.is_empty() {
        visit_hid_interfaces(
            Instant::now() + Duration::from_secs(4),
            |_, _, collection, _| {
                let interface = proven_parent(collection)?;
                if owners.contains_key(&interface) {
                    // DirectHid targets a collection under a composite interface.
                    return Ok(());
                }
                let physical = proven_parent(interface)?;
                let Some(targets) = owners.get(&physical) else {
                    return Ok(());
                };
                for (index, interface_id) in targets {
                    let Some(members) = &mut found[*index] else {
                        continue;
                    };
                    let result = (|| {
                        if !has_interface_id(interface, interface_id)? {
                            return Ok(None);
                        }
                        Ok::<_, HidQueryError>(Some(Attachment {
                            owner: requests[*index].owner,
                            interface: (interface, arrival(interface)?),
                            collection: (collection, arrival(collection)?),
                        }))
                    })();
                    match result {
                        Ok(Some(member)) if members.len() < MAX_COLLECTIONS_PER_INTERFACE => {
                            members.push(member)
                        }
                        Ok(None) => (),
                        Ok(Some(_)) | Err(_) => found[*index] = None,
                    }
                }
                Ok(())
            },
        )?;
    }

    let topologies = found
        .into_iter()
        .map(|members| {
            let members = members?;
            if members.is_empty()
                || members
                    .iter()
                    .any(|member| member.verify(member.collection.0, parent, arrival).is_err())
            {
                return None;
            }
            let mut bindings: Vec<_> = members
                .into_iter()
                .map(|member| member.binding(power))
                .collect();
            bindings.sort_unstable();
            Some(bindings)
        })
        .collect();
    if power_generation()? != power {
        return Err(HidQueryError::Disconnected);
    }
    Ok(topologies)
}
