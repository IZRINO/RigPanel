#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn direct_input_timeout_requires_an_accepted_cancel_and_proven_abort() {
        assert_eq!(
            after_cancel(
                Wait::Input,
                WAIT_TIMEOUT,
                true,
                Err(ERROR_OPERATION_ABORTED)
            ),
            Ok(Transfer::CleanInputTimeout)
        );
        let timed_out = Err(HidQueryError::Timeout.into());
        assert_eq!(
            after_cancel(
                Wait::Input,
                WAIT_TIMEOUT,
                false,
                Err(ERROR_OPERATION_ABORTED)
            ),
            timed_out
        );
        assert_eq!(
            after_cancel(Wait::Input, WAIT_TIMEOUT, true, Ok(64)),
            timed_out
        );
        assert_eq!(
            after_cancel(
                Wait::Output,
                WAIT_TIMEOUT,
                true,
                Err(ERROR_OPERATION_ABORTED)
            ),
            timed_out
        );
        assert_eq!(
            after_cancel(Wait::Input, WAIT_TIMEOUT, true, Err(ERROR_IO_INCOMPLETE)),
            Err(DirectHidError::CleanupPending)
        );
        assert_eq!(
            after_cancel(Wait::Queued, ERROR_IO_INCOMPLETE, true, Ok(64)),
            Ok(Transfer::Complete(64))
        );
    }

    const COLLECTION: HidCollection = HidCollection {
        interface_number: 0,
        usage_page: 0x000c,
        usage: 1,
        input_report_bytes: 4,
        output_report_bytes: 4,
        input_report_id: 0x4b,
        output_report_id: 0x4b,
    };

    #[test]
    fn report_id_confirmation_uses_same_direction_capability_evidence() {
        use windows_sys::Win32::Devices::HumanInterfaceDevice::HIDP_STATUS_INVALID_PREPARSED_DATA;

        let collection = HidCollection {
            input_report_bytes: 32,
            output_report_bytes: 64,
            input_report_id: 0x01,
            ..COLLECTION
        };
        let matches = |input_status, output_status, input_ids: &[u8], output_ids: &[u8]| {
            matches_report_ids(
                collection,
                |kind, id, len| {
                    if kind == HidP_Input {
                        assert_eq!((id, len), (0x01, 32));
                        input_status
                    } else {
                        assert_eq!(kind, HidP_Output);
                        assert_eq!((id, len), (0x4b, 64));
                        output_status
                    }
                },
                |kind, id| {
                    if kind == HidP_Input {
                        assert_eq!(id, 0x01);
                        Ok(input_ids.contains(&id))
                    } else {
                        assert_eq!(kind, HidP_Output);
                        assert_eq!(id, 0x4b);
                        Ok(output_ids.contains(&id))
                    }
                },
            )
        };

        assert_eq!(
            matches(
                HIDP_STATUS_SUCCESS,
                HIDP_STATUS_REPORT_DOES_NOT_EXIST,
                &[0x01],
                &[0x03, 0x4b]
            ),
            Ok(true)
        );
        assert_eq!(
            matches(
                HIDP_STATUS_SUCCESS,
                HIDP_STATUS_REPORT_DOES_NOT_EXIST,
                &[0x01, 0x4b],
                &[0x03]
            ),
            Ok(false)
        );
        assert_eq!(
            matches(
                HIDP_STATUS_REPORT_DOES_NOT_EXIST,
                HIDP_STATUS_SUCCESS,
                &[0x4b],
                &[0x01, 0x4b]
            ),
            Ok(false)
        );
        assert_eq!(
            matches(
                HIDP_STATUS_SUCCESS,
                HIDP_STATUS_INVALID_PREPARSED_DATA,
                &[0x01],
                &[0x4b]
            ),
            Err(win_error(
                "HidP_InitializeReportForID",
                HIDP_STATUS_INVALID_PREPARSED_DATA as u32
            ))
        );
        assert_eq!(
            matches(HIDP_STATUS_SUCCESS, HIDP_STATUS_SUCCESS, &[], &[]),
            Ok(true)
        );
        let capability_error = win_error(
            "HidP_GetValueCaps",
            HIDP_STATUS_INVALID_PREPARSED_DATA as u32,
        );
        assert_eq!(
            matches_report_ids(
                collection,
                |kind, _, _| {
                    if kind == HidP_Input {
                        HIDP_STATUS_SUCCESS
                    } else {
                        HIDP_STATUS_REPORT_DOES_NOT_EXIST
                    }
                },
                |kind, id| {
                    assert_eq!((kind, id), (HidP_Output, 0x4b));
                    Err(capability_error)
                },
            ),
            Err(capability_error)
        );
    }

    #[test]
    fn first_output_rechecks_uniqueness_after_the_drain_before_attempting_submission() {
        let already_attempted = Cell::new(false);
        let drained = Cell::new(false);
        let mut remaining = 512;
        let result = query_frames(
            COLLECTION,
            &mut remaining,
            |buffer, wait, _| {
                assert!(matches!(wait, Wait::Queued));
                drained.set(true);
                Ok((Transfer::QueueEmpty, buffer))
            },
            || {
                start_output(
                    &already_attempted,
                    || {
                        assert!(drained.get());
                        Err(HidQueryError::AmbiguousCollection.into())
                    },
                    || panic!("live handle alone cannot prove the first output is safe"),
                    || panic!("first output must not start on an ambiguous target"),
                )?
            },
            &mut |_| panic!("no reply without an output"),
        );
        assert!(matches!(
            result,
            Err(DirectHidError::Transport(
                HidQueryError::AmbiguousCollection
            ))
        ));
        assert!(!already_attempted.get());
    }

    #[test]
    fn clean_input_timeout_is_possible_only_after_the_full_output_completed() {
        for bytes_written in [2, 4] {
            let mut remaining = 512;
            let mut input_attempts = 0;
            let result = query_frames(
                COLLECTION,
                &mut remaining,
                |buffer, wait, _| match wait {
                    Wait::Queued => Ok((Transfer::QueueEmpty, buffer)),
                    Wait::Input => {
                        input_attempts += 1;
                        Ok((Transfer::CleanInputTimeout, buffer))
                    }
                    Wait::Output => unreachable!(),
                },
                || require_complete_output(Transfer::Complete(bytes_written), 4),
                &mut |_| panic!("no completed input in this exchange"),
            );
            if bytes_written == 4 {
                assert!(matches!(result, Ok(DirectHidQuery::CleanInputTimeout)));
                assert_eq!(input_attempts, 1);
            } else {
                assert!(matches!(
                    result,
                    Err(DirectHidError::Transport(HidQueryError::InvalidReport))
                ));
                assert_eq!(input_attempts, 0);
            }
        }
    }

    #[test]
    fn initial_bind_and_reopen_require_one_collection_and_the_same_attachment() {
        use super::super::Attachment;

        let collection = |node, arrival| CollectionPath {
            attachment: Attachment {
                owner: (10, 101),
                interface: (11, 102),
                collection: (node, arrival),
            },
            path: vec![node as u16, 0],
        };
        let power = [1000, 2000];
        let expected = [10, 101, 11, 102, 12, 103, 1000, 2000];
        assert_eq!(
            prove_path([Ok(None), Ok(Some(collection(12, 103)))], power, None)
                .unwrap()
                .1,
            expected
        );
        assert!(matches!(
            prove_path(
                [Ok(Some(collection(12, 103))), Ok(Some(collection(13, 104)))],
                power,
                Some(expected)
            ),
            Err(HidQueryError::AmbiguousCollection)
        ));
        assert!(matches!(
            prove_path(
                [Ok(None), Ok(Some(collection(12, 104)))],
                power,
                Some(expected)
            ),
            Err(HidQueryError::Disconnected)
        ));
        assert!(matches!(
            prove_path(
                [Ok(Some(collection(12, 103)))],
                [3000, 4000],
                Some(expected)
            ),
            Err(HidQueryError::Disconnected)
        ));
        assert!(matches!(
            prove_path([Ok(None)], power, Some(expected)),
            Err(HidQueryError::Disconnected)
        ));
    }

    #[test]
    fn fixed_inspection_checks_the_whole_topology_before_probing_descriptors() {
        use super::super::Attachment;

        let attachment = |collection| Attachment {
            owner: (10, 101),
            interface: (11, 102),
            collection,
        };
        let power = [1000, 2000];
        let target = (12, 103);
        let other = (13, 104);
        let descriptor_probes = Cell::new(0);
        let select = |present: &[(u32, u64)], expected: &[(u32, u64)], match_both| {
            descriptor_probes.set(0);
            let candidates = present
                .iter()
                .map(|&node| {
                    Ok(CollectionPath {
                        attachment: attachment(node),
                        path: Vec::new(),
                    })
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|&node| attachment(node).binding(power))
                .collect();
            select_direct_path(
                candidates,
                power,
                DirectHidTarget::Topology(&expected),
                |candidate| {
                    descriptor_probes.set(descriptor_probes.get() + 1);
                    Ok(
                        (match_both || candidate.attachment.collection.0 == target.0)
                            .then_some(candidate),
                    )
                },
            )
        };

        let binding = attachment(target).binding(power);
        assert_eq!(select(&[target], &[target], false).unwrap().1, binding);
        assert_eq!(descriptor_probes.get(), 1);
        assert_eq!(
            select(&[other, target], &[target, other], false).unwrap().1,
            binding
        );
        assert_eq!(descriptor_probes.get(), 2);
        assert!(matches!(
            select(&[target, other], &[target, other], true),
            Err(HidQueryError::AmbiguousCollection)
        ));

        for present in [
            vec![target, other, (14, 105)],
            vec![target],
            vec![(12, 105), other],
        ] {
            assert!(matches!(
                select(&present, &[target, other], false),
                Err(HidQueryError::Disconnected)
            ));
            assert_eq!(descriptor_probes.get(), 0);
        }
    }

    #[test]
    fn a_consumed_frame_counts_even_when_final_attachment_check_fails() {
        let mut remaining = 512;
        assert!(matches!(
            query_frames(
                COLLECTION,
                &mut remaining,
                |_, wait, consumed| {
                    assert!(matches!(wait, Wait::Queued));
                    *consumed = true;
                    Err(HidQueryError::Disconnected.into())
                },
                || panic!("query must not send to a changed attachment"),
                &mut |_| panic!("unverified input must not reach the predicate"),
            ),
            Err(DirectHidError::Transport(HidQueryError::Disconnected))
        ));
        assert_eq!(remaining, 511);
    }

    #[test]
    fn drain_and_candidate_caps_never_consume_a_thirty_third_frame() {
        let reads = Cell::new(0);
        let mut remaining = 512;
        assert!(matches!(
            query_frames(
                COLLECTION,
                &mut remaining,
                |buffer, wait, consumed| {
                    assert!(matches!(wait, Wait::Queued));
                    reads.set(reads.get() + 1);
                    *consumed = true;
                    Ok((Transfer::Complete(4), buffer))
                },
                || panic!("a saturated drain must stop before sending"),
                &mut |_| unreachable!(),
            ),
            Err(DirectHidError::InputBudgetExceeded)
        ));
        assert_eq!(reads.get(), 32);
        assert_eq!(remaining, 480);

        reads.set(0);
        let mut predicates = 0;
        assert!(matches!(
            query_frames(
                COLLECTION,
                &mut remaining,
                |mut buffer, wait, consumed| {
                    if matches!(wait, Wait::Queued) {
                        return Ok((Transfer::QueueEmpty, buffer));
                    }
                    reads.set(reads.get() + 1);
                    *consumed = true;
                    buffer[0] = if reads.get() <= 10 { 0x4c } else { 0x4b };
                    Ok((Transfer::Complete(4), buffer))
                },
                || {
                    assert_eq!(reads.get(), 0);
                    Ok(())
                },
                &mut |_| {
                    predicates += 1;
                    false
                },
            ),
            Err(DirectHidError::InputBudgetExceeded)
        ));
        assert_eq!(reads.get(), 32);
        assert_eq!(predicates, 22);
        assert_eq!(remaining, 448);
    }

    #[test]
    fn drained_rejected_and_matching_input_share_the_worker_budget() {
        let mut remaining = 512;
        for _ in 0..16 {
            let mut drained = 0;
            let mut candidates = 0;
            let reply = query_frames(
                COLLECTION,
                &mut remaining,
                |mut buffer, wait, consumed| match wait {
                    Wait::Queued if drained == 2 => Ok((Transfer::QueueEmpty, buffer)),
                    Wait::Queued => {
                        drained += 1;
                        *consumed = true;
                        Ok((Transfer::Complete(4), buffer))
                    }
                    Wait::Input => {
                        candidates += 1;
                        buffer[0] = 0x4b;
                        buffer[1] = candidates;
                        *consumed = true;
                        Ok((Transfer::Complete(4), buffer))
                    }
                    Wait::Output => unreachable!(),
                },
                || Ok(()),
                &mut |buffer| buffer[1] == 30,
            )
            .unwrap();
            assert!(matches!(reply, DirectHidQuery::Matched(buffer) if buffer == [0x4b, 30, 0, 0]));
        }
        assert_eq!(remaining, 0);
        assert!(matches!(
            query_frames(
                COLLECTION,
                &mut remaining,
                |_, _, _| panic!("input budget exhausted"),
                || panic!("query must stop before sending"),
                &mut |_| unreachable!(),
            ),
            Err(DirectHidError::InputBudgetExceeded)
        ));
    }

    #[test]
    fn a_foreign_id_counts_and_is_discarded_but_a_short_declared_id_is_terminal() {
        let mut remaining = 3;
        let mut candidates = 0;
        let result = query_frames(
            COLLECTION,
            &mut remaining,
            |mut buffer, wait, consumed| {
                if matches!(wait, Wait::Queued) {
                    return Ok((Transfer::QueueEmpty, buffer));
                }
                candidates += 1;
                buffer[0] = if candidates == 1 { 0x4c } else { 0x4b };
                *consumed = true;
                Ok((Transfer::Complete(2), buffer))
            },
            || Ok(()),
            &mut |_| panic!("neither short frame may reach the predicate"),
        );
        assert!(matches!(
            result,
            Err(DirectHidError::Transport(HidQueryError::InvalidReport))
        ));
        assert_eq!(candidates, 2);
        assert_eq!(remaining, 1);
    }
}
use std::cell::{Cell, UnsafeCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0_0,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CM_Unregister_Notification,
    CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDP_REPORT_TYPE, HIDP_STATUS_REPORT_DOES_NOT_EXIST, HIDP_STATUS_SUCCESS,
    HidP_InitializeReportForID, HidP_Input, HidP_Output,
};
use windows_sys::Win32::Devices::Usb::GUID_DEVINTERFACE_USB_DEVICE;
use windows_sys::Win32::Foundation::{
    ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_SUCCESS, NTSTATUS,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResultEx, OVERLAPPED};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use super::super::scan_usb_strict;
use super::{
    CollectionPath, GUID, Handle, HidD_GetHidGuid, HidSession, arrival, check_deadline,
    collection_paths_with, config_error, confirm_descriptor, discovery_error, last_error,
    matches_descriptor_with, output_report, power_generation, proven_parent, select_direct_owner,
    unique_collection, win_error,
};
use crate::{DirectHidError, DirectHidQuery, DirectHidTarget, HidCollection, HidQueryError, UsbId};

pub(crate) fn open_direct_hid(
    model: UsbId,
    collection: HidCollection,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidSession, DirectHidError> {
    const MAX_REPORT_BYTES: u16 = 4096;
    if collection.usage_page == 0
        || collection.usage == 0
        || !(1..=MAX_REPORT_BYTES).contains(&collection.input_report_bytes)
        || !(1..=MAX_REPORT_BYTES).contains(&collection.output_report_bytes)
    {
        return Err(HidQueryError::InvalidReport.into());
    }
    check_deadline(deadline)?;
    let topology = TopologyWatch::new()?;
    let (path, binding) = unique_path(model, collection, target, deadline)?;
    topology.verify()?;
    let session = DirectHidSession {
        inner: path.open_with(
            model,
            collection,
            Some(binding),
            deadline,
            matches_descriptor,
        )?,
        topology,
        model,
        terminal: None,
        output_attempted: Cell::new(false),
    };
    session.verify_current()?;
    Ok(session)
}

fn unique_path(
    model: UsbId,
    collection: HidCollection,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<(CollectionPath, [u64; 8]), HidQueryError> {
    check_deadline(deadline)?;
    let power = power_generation()?;
    let reference = match target {
        DirectHidTarget::Discover => None,
        DirectHidTarget::Bound(binding) => Some(binding),
        DirectHidTarget::Topology(bindings) => {
            Some(*bindings.first().ok_or(HidQueryError::Disconnected)?)
        }
    };
    if reference.is_some_and(|binding| binding[6..] != power) {
        return Err(HidQueryError::Disconnected);
    }
    let inventory = scan_usb_strict(model).map_err(discovery_error)?;
    let owner = select_direct_owner(
        inventory
            .physical
            .iter()
            .filter_map(|(&node, device)| device.as_ref().map(|_| node)),
        reference,
    )?;
    check_deadline(deadline)?;
    let owner_stamp = arrival(owner)?;
    if reference.is_some_and(|binding| binding[1] != owner_stamp) {
        return Err(HidQueryError::Disconnected);
    }
    let mut paths = collection_paths_with(
        &[(owner, Ok(owner_stamp))].into(),
        model,
        collection,
        deadline,
        |node| {
            let interface = proven_parent(node)?;
            if inventory.physical.contains_key(&interface) {
                return Ok(None);
            }
            let physical = proven_parent(interface)?;
            Ok(
                (physical == owner && !inventory.physical.contains_key(&node))
                    .then_some((owner, interface)),
            )
        },
    )?;
    select_direct_path(
        paths.remove(&owner).unwrap_or_default(),
        power,
        target,
        |candidate| confirm_descriptor(candidate, model, collection, deadline, matches_descriptor),
    )
}

fn select_direct_path(
    candidates: Vec<Result<CollectionPath, HidQueryError>>,
    power: [u64; 2],
    target: DirectHidTarget<'_>,
    confirm: impl Fn(CollectionPath) -> Result<Option<CollectionPath>, HidQueryError>,
) -> Result<(CollectionPath, [u64; 8]), HidQueryError> {
    let binding = match target {
        DirectHidTarget::Discover => None,
        DirectHidTarget::Bound(binding) => Some(binding),
        DirectHidTarget::Topology(expected) => {
            // A new collection on this interface can affect uniqueness. Prove
            // the entire PnP set before opening any descriptor handles.
            if expected.is_empty() || expected.len() != candidates.len() {
                return Err(HidQueryError::Disconnected);
            }
            let mut actual = candidates
                .iter()
                .map(|candidate| {
                    candidate
                        .as_ref()
                        .map(|path| path.attachment.binding(power))
                        .map_err(|&error| error)
                })
                .collect::<Result<Vec<_>, _>>()?;
            actual.sort_unstable();
            let mut expected = expected.to_vec();
            expected.sort_unstable();
            if actual != expected {
                return Err(HidQueryError::Disconnected);
            }
            None
        }
    };
    prove_path(
        candidates.into_iter().map(|candidate| confirm(candidate?)),
        power,
        binding,
    )
}

fn prove_path(
    candidates: impl IntoIterator<Item = Result<Option<CollectionPath>, HidQueryError>>,
    power: [u64; 2],
    target: Option<[u64; 8]>,
) -> Result<(CollectionPath, [u64; 8]), HidQueryError> {
    let path = unique_collection(candidates).map_err(|error| {
        if target.is_some() && error == HidQueryError::NoMatchingCollection {
            HidQueryError::Disconnected
        } else {
            error
        }
    })?;
    let binding = path.attachment.binding(power);
    if target.is_some_and(|expected| expected != binding) {
        return Err(HidQueryError::Disconnected);
    }
    Ok((path, binding))
}

fn matches_descriptor(
    handle: &Handle,
    model: UsbId,
    collection: HidCollection,
) -> Result<bool, HidQueryError> {
    matches_descriptor_with(handle, model, collection, |preparsed, caps| {
        matches_report_ids(
            collection,
            |kind, id, len| {
                let mut bytes = vec![0u8; usize::from(len)];
                // SAFETY: this preparsed descriptor and exactly sized scratch
                // are live, and the parser takes no report I/O handle.
                unsafe {
                    HidP_InitializeReportForID(
                        kind,
                        id,
                        preparsed.0,
                        bytes.as_mut_ptr(),
                        len.into(),
                    )
                }
            },
            |kind, id| {
                let (buttons, values) = if kind == HidP_Input {
                    (caps.NumberInputButtonCaps, caps.NumberInputValueCaps)
                } else {
                    (caps.NumberOutputButtonCaps, caps.NumberOutputValueCaps)
                };
                preparsed.supports_report(kind, id, buttons, values)
            },
        )
    })
}

fn matches_report_ids(
    collection: HidCollection,
    mut initialize: impl FnMut(HIDP_REPORT_TYPE, u8, u16) -> NTSTATUS,
    mut capability_match: impl FnMut(HIDP_REPORT_TYPE, u8) -> Result<bool, HidQueryError>,
) -> Result<bool, HidQueryError> {
    let mut has_id = |kind, id, len| match initialize(kind, id, len) {
        HIDP_STATUS_SUCCESS => Ok(true),
        // Some descriptors expose IDs through button/value capabilities even
        // when report initialization rejects them. Require positive evidence
        // for this exact ID in the same report direction.
        HIDP_STATUS_REPORT_DOES_NOT_EXIST => capability_match(kind, id),
        status => Err(win_error("HidP_InitializeReportForID", status as u32)),
    };
    Ok(has_id(
        HidP_Input,
        collection.input_report_id,
        collection.input_report_bytes,
    )? && has_id(
        HidP_Output,
        collection.output_report_id,
        collection.output_report_bytes,
    )?)
}

pub(crate) struct DirectHidSession {
    inner: HidSession,
    topology: TopologyWatch,
    model: UsbId,
    terminal: Option<DirectHidError>,
    output_attempted: Cell<bool>,
}

impl DirectHidSession {
    pub(crate) fn binding(&self) -> [u64; 8] {
        self.inner.binding()
    }

    pub(crate) fn verify_current(&self) -> Result<(), DirectHidError> {
        if let Some(error) = self.terminal {
            return Err(error);
        }
        check_deadline(self.inner.deadline)?;
        self.topology.verify()?;
        self.inner.verify_attachment()?;
        self.topology.verify()?;
        Ok(check_deadline(self.inner.deadline)?)
    }

    pub(crate) fn verify_unique(&self) -> Result<(), DirectHidError> {
        self.verify_unique_at(self.inner.deadline)
    }

    fn verify_unique_at(&self, deadline: Instant) -> Result<(), DirectHidError> {
        self.verify_at(deadline)?;
        let target = DirectHidTarget::Bound(self.binding());
        let (path, _) = unique_path(self.model, self.inner.collection, target, deadline)?;
        if path.path != self.inner.target.path {
            return Err(HidQueryError::Disconnected.into());
        }
        self.verify_at(deadline)
    }

    pub(crate) fn send(
        &mut self,
        request: &[u8],
        deadline: Instant,
        output_may_have_submitted: &mut bool,
    ) -> Result<(), DirectHidError> {
        let deadline = deadline.min(self.inner.report_deadline());
        let output = output_report(self.inner.collection, request)?;
        let result = self.send_output(output, deadline, output_may_have_submitted);
        if let Err(error) = result {
            self.terminal = Some(error);
        }
        result
    }

    pub(crate) fn query(
        &mut self,
        request: &[u8],
        deadline: Instant,
        remaining_input: &mut usize,
        output_may_have_submitted: &mut bool,
        accepts: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<DirectHidQuery, DirectHidError> {
        let deadline = deadline.min(self.inner.report_deadline());
        let output = output_report(self.inner.collection, request)?;
        let result = query_frames(
            self.inner.collection,
            remaining_input,
            |input, wait, consumed| self.transfer(input, wait, deadline, consumed),
            || self.send_output(output, deadline, output_may_have_submitted),
            accepts,
        )
        .and_then(|reply| {
            match reply {
                DirectHidQuery::Matched(_) => self.verify_at(deadline)?,
                DirectHidQuery::CleanInputTimeout => self.verify_current()?,
            }
            Ok(reply)
        });
        if let Err(error) = result {
            self.terminal = Some(error);
        }
        result
    }

    fn verify_at(&self, deadline: Instant) -> Result<(), DirectHidError> {
        self.verify_current()?;
        Ok(check_deadline(deadline)?)
    }

    fn send_output(
        &self,
        output: Vec<u8>,
        deadline: Instant,
        output_may_have_submitted: &mut bool,
    ) -> Result<(), DirectHidError> {
        let len = output.len() as u32;
        let (result, _) =
            self.transfer(output, Wait::Output, deadline, output_may_have_submitted)?;
        require_complete_output(result, len)
    }

    fn transfer(
        &self,
        bytes: Vec<u8>,
        wait: Wait,
        deadline: Instant,
        report_accounted: &mut bool,
    ) -> Result<(Transfer, Vec<u8>), DirectHidError> {
        let event = Handle::event()?;
        let mut io = Box::new(PendingIo {
            state: UnsafeCell::new(OVERLAPPED {
                hEvent: event.0,
                ..Default::default()
            }),
            event,
            bytes: UnsafeCell::new(bytes),
        });
        let start = match wait {
            Wait::Output => start_output(
                &self.output_attempted,
                || self.verify_unique_at(deadline),
                || self.verify_at(deadline),
                || {
                    *report_accounted = true;
                    io.start(&self.inner.handle, wait)
                },
            )?,
            Wait::Queued | Wait::Input => {
                self.verify_at(deadline)?;
                io.start(&self.inner.handle, wait)
            }
        };
        if start.is_ok() {
            *report_accounted = true;
        } else if let Err(code) = start
            && code != ERROR_IO_PENDING
        {
            self.verify_at(deadline)?;
            return Err(win_error(wait.operation(), code).into());
        }
        if let Err(error) = self.verify_at(deadline) {
            if start == Err(ERROR_IO_PENDING) {
                let (_io, evidence) =
                    io.cancel_and_reap(&self.inner.handle, self.inner.deadline)?;
                *report_accounted |= evidence.completion.is_ok();
            }
            return Err(error);
        }
        let millis = match wait {
            Wait::Queued => 0,
            Wait::Input | Wait::Output => remaining_ms(deadline),
        };
        let completed = io.wait(&self.inner.handle, millis);
        let after_wait = self.verify_current();
        let outcome = match completed {
            Ok(count) => {
                *report_accounted = true;
                Ok(Transfer::Complete(count))
            }
            Err(code) if start == Err(ERROR_IO_PENDING) => {
                let evidence;
                (io, evidence) = io.cancel_and_reap(&self.inner.handle, self.inner.deadline)?;
                *report_accounted |= evidence.completion.is_ok();
                after_cancel(wait, code, evidence.requested, evidence.completion)
            }
            Err(code) => Err(win_error(wait.operation(), code).into()),
        };
        // A timeout that ends only the response wait is the sole outcome
        // permitted past the exchange deadline. It still needs a live target
        // and remaining worker time.
        after_wait?;
        self.verify_current()?;
        let outcome = outcome?;
        if outcome != Transfer::CleanInputTimeout {
            check_deadline(deadline)?;
        }
        Ok((outcome, io.bytes.into_inner()))
    }
}

fn start_output<T>(
    output_attempted: &Cell<bool>,
    verify_unique: impl FnOnce() -> Result<(), DirectHidError>,
    verify_current: impl FnOnce() -> Result<(), DirectHidError>,
    start: impl FnOnce() -> T,
) -> Result<T, DirectHidError> {
    if output_attempted.get() {
        verify_current()?;
    } else {
        verify_unique()?;
        output_attempted.set(true);
    }
    Ok(start())
}

fn require_complete_output(outcome: Transfer, expected_bytes: u32) -> Result<(), DirectHidError> {
    if outcome != Transfer::Complete(expected_bytes) {
        return Err(HidQueryError::InvalidReport.into());
    }
    Ok(())
}

struct CancelEvidence {
    requested: bool,
    completion: Result<u32, u32>,
}

struct PendingIo {
    state: UnsafeCell<OVERLAPPED>,
    event: Handle,
    bytes: UnsafeCell<Vec<u8>>,
}

impl PendingIo {
    fn start(&self, handle: &Handle, wait: Wait) -> Result<(), u32> {
        #[cfg(test)]
        super::probe::report(wait.operation());
        // SAFETY: this is the only access to the owned buffer before the
        // transfer. There will be no further access until completion.
        let (bytes, count) = unsafe {
            let bytes = &mut *self.bytes.get();
            (bytes.as_mut_ptr(), bytes.len() as u32)
        };
        let overlapped = self.state.get();
        // SAFETY: the independently owned buffer, interior-mutable
        // OVERLAPPED, and event outlive the transfer, including cancellation.
        let started = unsafe {
            match wait {
                Wait::Queued | Wait::Input => {
                    ReadFile(handle.0, bytes, count, null_mut(), overlapped)
                }
                Wait::Output => WriteFile(handle.0, bytes, count, null_mut(), overlapped),
            }
        };
        (started != 0).then_some(()).ok_or_else(last_error)
    }

    fn wait(&self, handle: &Handle, millis: u32) -> Result<u32, u32> {
        let mut count = 0;
        // SAFETY: state and handle are exactly the values used to start this
        // operation, and all storage remains live.
        let done =
            unsafe { GetOverlappedResultEx(handle.0, self.state.get(), &mut count, millis, 0) };
        (done != 0).then_some(count).ok_or_else(last_error)
    }

    fn cancel_and_reap(
        self: Box<Self>,
        handle: &Handle,
        deadline: Instant,
    ) -> Result<(Box<Self>, CancelEvidence), DirectHidError> {
        // SAFETY: this cancels only this request. Requesting cancellation
        // doesn't prove completion, so we wait for and check its result.
        let requested = unsafe { CancelIoEx(handle.0, self.state.get()) } != 0;
        let completion = self.wait(handle, remaining_ms(deadline));
        // SAFETY: this is the still-live manual-reset overlapped event.
        let signaled = unsafe { WaitForSingleObject(self.event.0, 0) } == WAIT_OBJECT_0;
        let completed = completion.is_ok()
            || (signaled && !matches!(completion, Err(WAIT_TIMEOUT | ERROR_IO_INCOMPLETE)));
        if !completed {
            // Retain all addresses Windows may still be using through
            // supervised worker exit. No further operation will be sent.
            let _ = Box::into_raw(self);
            return Err(DirectHidError::CleanupPending);
        }
        Ok((
            self,
            CancelEvidence {
                requested,
                completion,
            },
        ))
    }
}

fn remaining_ms(deadline: Instant) -> u32 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_nanos()
        .div_ceil(1_000_000)
        .min(u128::from(u32::MAX - 1)) as u32
}

const MAX_DRAIN: usize = 32;
const MAX_CANDIDATES: usize = 32;

fn query_frames(
    collection: HidCollection,
    remaining: &mut usize,
    mut read: impl FnMut(Vec<u8>, Wait, &mut bool) -> Result<(Transfer, Vec<u8>), DirectHidError>,
    write: impl FnOnce() -> Result<(), DirectHidError>,
    accepts: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<DirectHidQuery, DirectHidError> {
    let mut buffer = vec![0; usize::from(collection.input_report_bytes)];
    let mut empty = false;
    for _ in 0..MAX_DRAIN {
        let outcome;
        (outcome, buffer) =
            read_with_budget(collection, buffer, Wait::Queued, remaining, &mut read)?;
        match outcome {
            Transfer::QueueEmpty => {
                empty = true;
                break;
            }
            Transfer::Complete(_) => {}
            Transfer::CleanInputTimeout => return Err(HidQueryError::InvalidReport.into()),
        }
    }
    if !empty {
        // The queue is unproven after a saturated drain. Never consume a
        // 33rd stale frame or issue a query against unproven queue state.
        return Err(DirectHidError::InputBudgetExceeded);
    }
    write()?;
    for _ in 0..MAX_CANDIDATES {
        let outcome;
        (outcome, buffer) =
            read_with_budget(collection, buffer, Wait::Input, remaining, &mut read)?;
        match outcome {
            Transfer::Complete(_) => {
                if buffer.first() == Some(&collection.input_report_id) && accepts(&buffer) {
                    return Ok(DirectHidQuery::Matched(buffer));
                }
            }
            Transfer::CleanInputTimeout => return Ok(DirectHidQuery::CleanInputTimeout),
            Transfer::QueueEmpty => return Err(HidQueryError::InvalidReport.into()),
        }
    }
    Err(DirectHidError::InputBudgetExceeded)
}

fn read_with_budget(
    collection: HidCollection,
    buffer: Vec<u8>,
    wait: Wait,
    remaining: &mut usize,
    read: impl FnOnce(Vec<u8>, Wait, &mut bool) -> Result<(Transfer, Vec<u8>), DirectHidError>,
) -> Result<(Transfer, Vec<u8>), DirectHidError> {
    if *remaining == 0 {
        return Err(DirectHidError::InputBudgetExceeded);
    }
    let mut consumed = false;
    let result = read(buffer, wait, &mut consumed);
    if consumed {
        *remaining -= 1;
    }
    let (outcome, buffer) = result?;
    if let Transfer::Complete(count) = outcome
        && (count == 0
            || count as usize > buffer.len()
            || (buffer[0] == collection.input_report_id
                && count != u32::from(collection.input_report_bytes)))
    {
        return Err(HidQueryError::InvalidReport.into());
    }
    Ok((outcome, buffer))
}

struct TopologyWatch {
    _usb: InterfaceNotification,
    _hid: InterfaceNotification,
    changed: Arc<AtomicBool>,
}

impl TopologyWatch {
    fn new() -> Result<Self, HidQueryError> {
        let changed = Arc::new(AtomicBool::new(false));
        let mut guid = GUID::default();
        // SAFETY: Windows fills the live HID interface class GUID.
        unsafe { HidD_GetHidGuid(&mut guid) };
        Ok(Self {
            _usb: InterfaceNotification::register(GUID_DEVINTERFACE_USB_DEVICE, &changed)?,
            _hid: InterfaceNotification::register(guid, &changed)?,
            changed,
        })
    }

    fn verify(&self) -> Result<(), HidQueryError> {
        if self.changed.load(Ordering::Acquire) {
            // The notification alone supplies no proof of the matching
            // topology, including transient second devices or collections.
            return Err(HidQueryError::Disconnected);
        }
        Ok(())
    }
}

struct InterfaceNotification {
    handle: HCMNOTIFICATION,
    context: *const AtomicBool,
}

impl InterfaceNotification {
    fn register(guid: GUID, changed: &Arc<AtomicBool>) -> Result<Self, HidQueryError> {
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface = CM_NOTIFY_FILTER_0_0 { ClassGuid: guid };
        let context = Arc::into_raw(Arc::clone(changed));
        let mut handle = null_mut();
        // SAFETY: filter and output are ABI-sized and live. The raw Arc ref
        // keeps callback state alive through unregistration.
        let status = unsafe {
            CM_Register_Notification(&filter, context.cast(), Some(topology_changed), &mut handle)
        };
        if status != CR_SUCCESS {
            // SAFETY: unsuccessful registration didn't retain the context.
            drop(unsafe { Arc::from_raw(context) });
            return Err(config_error("CM_Register_Notification", status));
        }
        Ok(Self { handle, context })
    }
}

impl Drop for InterfaceNotification {
    fn drop(&mut self) {
        // SAFETY: this guard owns the registration. Success means callback
        // completion, so the raw Arc reference can then be released.
        if unsafe { CM_Unregister_Notification(self.handle) } == CR_SUCCESS {
            drop(unsafe { Arc::from_raw(self.context) });
        }
    }
}

unsafe extern "system" fn topology_changed(
    _notification: HCMNOTIFICATION,
    context: *const c_void,
    _action: CM_NOTIFY_ACTION,
    _data: *const CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    // SAFETY: registration holds an Arc ref until every callback has finished.
    unsafe { (*context.cast::<AtomicBool>()).store(true, Ordering::Release) };
    ERROR_SUCCESS
}

#[derive(Clone, Copy)]
enum Wait {
    Queued,
    Input,
    Output,
}

impl Wait {
    fn operation(self) -> &'static str {
        match self {
            Self::Queued | Self::Input => "ReadFile",
            Self::Output => "WriteFile",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Transfer {
    Complete(u32),
    QueueEmpty,
    CleanInputTimeout,
}

fn after_cancel(
    wait: Wait,
    wait_error: u32,
    cancel_requested: bool,
    completion: Result<u32, u32>,
) -> Result<Transfer, DirectHidError> {
    if completion == Err(ERROR_IO_INCOMPLETE) {
        return Err(DirectHidError::CleanupPending);
    }
    match (wait, wait_error, cancel_requested, completion) {
        (Wait::Queued, ERROR_IO_INCOMPLETE, _, Ok(count)) => Ok(Transfer::Complete(count)),
        (Wait::Queued, ERROR_IO_INCOMPLETE, true, Err(ERROR_OPERATION_ABORTED)) => {
            Ok(Transfer::QueueEmpty)
        }
        (Wait::Input, WAIT_TIMEOUT, true, Err(ERROR_OPERATION_ABORTED)) => {
            Ok(Transfer::CleanInputTimeout)
        }
        (_, WAIT_TIMEOUT | ERROR_IO_INCOMPLETE, _, _) => Err(HidQueryError::Timeout.into()),
        _ => Err(win_error(wait.operation(), wait_error).into()),
    }
}
