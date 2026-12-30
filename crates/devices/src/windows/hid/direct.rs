#[cfg(test)]
#[allow(clippy::items_after_test_module)]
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
            |wait, _, _| {
                assert!(matches!(wait, Wait::Queued));
                drained.set(true);
                Ok(ReadOutcome::QueueEmpty)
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
                |wait, _, _| match wait {
                    Wait::Queued => Ok(ReadOutcome::QueueEmpty),
                    Wait::Input => {
                        input_attempts += 1;
                        Ok(ReadOutcome::CleanInputTimeout)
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
                |wait, consumed, _| {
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
                |wait, consumed, _| {
                    assert!(matches!(wait, Wait::Queued));
                    reads.set(reads.get() + 1);
                    *consumed = true;
                    Ok(ReadOutcome::Consumed)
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
                |wait, consumed, inspect| {
                    if matches!(wait, Wait::Queued) {
                        return Ok(ReadOutcome::QueueEmpty);
                    }
                    reads.set(reads.get() + 1);
                    *consumed = true;
                    let buffer = [if reads.get() <= 10 { 0x4c } else { 0x4b }, 0, 0, 0];
                    inspect(&buffer)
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
                |wait, consumed, inspect| match wait {
                    Wait::Queued if drained == 2 => Ok(ReadOutcome::QueueEmpty),
                    Wait::Queued => {
                        drained += 1;
                        *consumed = true;
                        Ok(ReadOutcome::Consumed)
                    }
                    Wait::Input => {
                        candidates += 1;
                        let buffer = [0x4b, candidates, 0, 0];
                        *consumed = true;
                        Ok(inspect(&buffer)?)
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
            |wait, consumed, inspect| {
                if matches!(wait, Wait::Queued) {
                    return Ok(ReadOutcome::QueueEmpty);
                }
                candidates += 1;
                let buffer = [if candidates == 1 { 0x4c } else { 0x4b }, 0];
                *consumed = true;
                inspect(&buffer)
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

    #[test]
    fn atomic_generation_bump_invalidates_steady_frame_skip_and_triggers_verify_attachment() {
        let generation = AtomicU64::new(7);
        let guard = GenerationGuard::new(generation.load(Ordering::Acquire));
        let verifies = Cell::new(0);

        // Steady-state read frame at unchanged generation skips full verify_attachment.
        for _ in 0..8 {
            guard
                .check(generation.load(Ordering::Acquire), false, || {
                    verifies.set(verifies.get() + 1);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(verifies.get(), 0);

        // Mandatory full check (open, pre-first-write, error retry) always verifies.
        guard
            .check(generation.load(Ordering::Acquire), true, || {
                verifies.set(verifies.get() + 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(verifies.get(), 1);

        // Bumping the AtomicU64 invalidates the steady-frame skip and triggers verify_attachment.
        generation.fetch_add(1, Ordering::Release);
        guard
            .check(generation.load(Ordering::Acquire), false, || {
                verifies.set(verifies.get() + 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(verifies.get(), 2);

        // Subsequent steady frames at the new generation skip again until another bump.
        guard
            .check(generation.load(Ordering::Acquire), false, || {
                verifies.set(verifies.get() + 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(verifies.get(), 2);

        // A failing verify_attachment propagates and does NOT advance verified generation.
        generation.fetch_add(1, Ordering::Release);
        let err = guard
            .check(generation.load(Ordering::Acquire), false, || {
                verifies.set(verifies.get() + 1);
                Err(HidQueryError::Disconnected.into())
            })
            .unwrap_err();
        assert_eq!(err, HidQueryError::Disconnected.into());
        assert_eq!(verifies.get(), 3);
        // Repeating the check still calls verify_attachment because generation wasn't committed.
        let _ = guard.check(generation.load(Ordering::Acquire), false, || {
            verifies.set(verifies.get() + 1);
            Err(HidQueryError::Disconnected.into())
        });
        assert_eq!(verifies.get(), 4);
    }

    #[test]
    fn io_slot_reuses_single_event_handle_and_buffer_allocation() {
        let mut slot = IoSlot::new(64).unwrap();
        let initial_event = slot.event.0;
        let initial_ptr = unsafe { (*slot.buffer.get()).as_ptr() };

        slot.fill_output(
            HidCollection {
                output_report_bytes: 64,
                output_report_id: 0x4b,
                ..COLLECTION
            },
            &[0x4b, 0x80, 0x85],
        )
        .unwrap();
        slot.reset_overlapped().unwrap();

        let after_event = slot.event.0;
        let after_ptr = slot.buffer.get_mut().as_ptr();
        assert_eq!(initial_event, after_event);
        assert_eq!(initial_ptr, after_ptr);
        assert_eq!(&slot.buffer.get_mut()[..4], &[0x4b, 0x80, 0x85, 0x00]);
    }

    #[test]
    fn win11_cross_direction_quirk_and_multi_collection_disambiguation() {
        // 1. ATK 373B:1342 IF1 FF02:0002: 17 B / 0x08 control vs 42 B / 0x0D LCD.
        let atk_ctrl = HidCollectionMatcher {
            interface_number: 1,
            usage_page: 0xFF02,
            usage: 0x0002,
            input_report_bytes: 17,
            output_report_bytes: 17,
            feature_report_bytes: 0,
            input_report_id: 0x08,
            output_report_id: 0x08,
            feature_report_id: 0,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::Control,
        };
        let atk_lcd = HidCollectionMatcher {
            input_report_bytes: 42,
            output_report_bytes: 42,
            input_report_id: 0x0D,
            output_report_id: 0x0D,
            role: HidCollectionRole::Auxiliary,
            ..atk_ctrl.clone()
        };
        assert_ne!(atk_ctrl.descriptor_key(), atk_lcd.descriptor_key());
        assert!(matches_matcher_caps(&atk_ctrl, 0xFF02, 0x0002, 17, 17, 0));
        assert!(!matches_matcher_caps(&atk_ctrl, 0xFF02, 0x0002, 42, 42, 0));

        // 2. ASUS TX75 asymmetric 64B In / 65B Out vs FF00:00FF and FF01:0001,
        // plus read-only IF3 FFC0:0001 (21B In / 0B Out).
        let tx_ctrl = HidCollectionMatcher {
            interface_number: 2,
            usage_page: 0xFF00,
            usage: 0x0001,
            input_report_bytes: 64,
            output_report_bytes: 65,
            feature_report_bytes: 0,
            input_report_id: 2,
            output_report_id: 2,
            feature_report_id: 0,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::Control,
        };
        assert!(matches_matcher_caps(&tx_ctrl, 0xFF00, 0x0001, 64, 65, 0));
        assert!(!matches_matcher_caps(&tx_ctrl, 0xFF00, 0x00FF, 64, 65, 0));
        assert!(!matches_matcher_caps(&tx_ctrl, 0xFF01, 0x0001, 64, 64, 0));

        let tx_event = HidCollectionMatcher {
            interface_number: 3,
            usage_page: 0xFFC0,
            usage: 0x0001,
            input_report_bytes: 21,
            output_report_bytes: 0,
            feature_report_bytes: 0,
            input_report_id: 4,
            output_report_id: 0,
            feature_report_id: 0,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::EventPush,
        };
        assert!(matches_matcher_caps(&tx_event, 0xFFC0, 0x0001, 21, 0, 0));
        assert!(!matches_matcher_caps(&tx_event, 0xFFC0, 0x0001, 21, 21, 0));

        // 3. Win11 hid.dll cross-direction quirk:
        // Input has ID 0x04; Feature has cap-proved ID 0x07 (and 0x04 is NOT in Feature caps).
        // HidP_InitializeReportForID(HidP_Feature, 0x04) falsely returns SUCCESS,
        // and HidP_InitializeReportForID(HidP_Feature, 0x07) falsely returns REPORT_DOES_NOT_EXIST.
        let feat_real = HidCollectionMatcher {
            interface_number: 1,
            usage_page: 0xFF04,
            usage: 0x0002,
            input_report_bytes: 10,
            output_report_bytes: 0,
            feature_report_bytes: 257,
            input_report_id: 0x04,
            output_report_id: 0,
            feature_report_id: 0x07,
            input_report_ids: Vec::new(),
            output_report_ids: Vec::new(),
            feature_report_ids: Vec::new(),
            role: HidCollectionRole::Auxiliary,
        };
        let feat_spoof = HidCollectionMatcher {
            feature_report_id: 0x04,
            ..feat_real.clone()
        };
        let eval_quirk = |matcher: &HidCollectionMatcher| {
            matches_matcher_report_ids(
                matcher,
                |kind, id, _len| {
                    if kind == HidP_Input {
                        if id == 0x04 {
                            HIDP_STATUS_SUCCESS
                        } else {
                            HIDP_STATUS_REPORT_DOES_NOT_EXIST
                        }
                    } else if kind == HidP_Feature {
                        // Win11 quirk: validates against Input ID 0x04!
                        if id == 0x04 {
                            HIDP_STATUS_SUCCESS
                        } else {
                            HIDP_STATUS_REPORT_DOES_NOT_EXIST
                        }
                    } else {
                        HIDP_STATUS_REPORT_DOES_NOT_EXIST
                    }
                },
                |kind| {
                    Ok(if kind == HidP_Input {
                        vec![0x04]
                    } else if kind == HidP_Feature {
                        vec![0x07]
                    } else {
                        Vec::new()
                    })
                },
            )
        };
        assert_eq!(eval_quirk(&feat_real), Ok(true));
        assert_eq!(eval_quirk(&feat_spoof), Ok(false));

        // 4. Multi-Report-ID array requires every declared ID to exist.
        let multi_id = HidCollectionMatcher {
            input_report_id: 0x02,
            input_report_ids: vec![0x02, 0x05],
            ..tx_event
        };
        assert_eq!(
            matches_matcher_report_ids(
                &multi_id,
                |_, id, _| {
                    if matches!(id, 0x02 | 0x05) {
                        HIDP_STATUS_SUCCESS
                    } else {
                        HIDP_STATUS_REPORT_DOES_NOT_EXIST
                    }
                },
                |_| Ok(vec![0x02, 0x05]),
            ),
            Ok(true)
        );
        assert_eq!(
            matches_matcher_report_ids(
                &multi_id,
                |_, id, _| {
                    if id == 0x02 {
                        HIDP_STATUS_SUCCESS
                    } else {
                        HIDP_STATUS_REPORT_DOES_NOT_EXIST
                    }
                },
                |_| Ok(vec![0x02]),
            ),
            Ok(false)
        );
    }

    #[test]
    fn event_push_budget_caps_drain_at_16_without_hardcoded_512() {
        let budget = HidCollectionRole::EventPush.default_queue_budget();
        assert_eq!(budget.max_drain, 16);
        assert_eq!(budget.max_candidates, 16);
        assert_eq!(budget.max_pending_events, 64);

        let reads = Cell::new(0);
        let mut remaining = budget.max_pending_events;
        let result = query_frames_with(
            &[4],
            21,
            budget,
            &mut remaining,
            |wait, consumed, _| {
                assert!(matches!(wait, Wait::Queued));
                reads.set(reads.get() + 1);
                *consumed = true;
                Ok(ReadOutcome::Consumed)
            },
            || panic!("must stop after role-graded drain budget"),
            &mut |_| unreachable!(),
        );
        assert!(matches!(result, Err(DirectHidError::InputBudgetExceeded)));
        assert_eq!(reads.get(), 16);
        assert_eq!(remaining, 48);
    }

    #[test]
    fn stop_event_is_manual_reset_and_thread_safe_signal() {
        let stop = Arc::new(StopEvent::new().unwrap());
        let handle = HidEventStopHandle {
            stop: Arc::clone(&stop),
        };
        assert!(!stop.is_signaled());
        let join = std::thread::spawn(move || handle.stop());
        join.join().unwrap();
        assert!(stop.is_signaled());
        // Manual-reset stays signaled on subsequent checks.
        assert!(stop.is_signaled());
    }
}
use std::cell::{Cell, UnsafeCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;

use std::collections::BTreeMap;
use std::time::Duration;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0_0,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CM_Unregister_Notification,
    CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDP_REPORT_TYPE, HIDP_STATUS_REPORT_DOES_NOT_EXIST, HIDP_STATUS_SUCCESS, HidP_Feature,
    HidP_InitializeReportForID, HidP_Input, HidP_Output,
};
use windows_sys::Win32::Devices::Usb::GUID_DEVINTERFACE_USB_DEVICE;
use windows_sys::Win32::Foundation::{
    ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_SUCCESS, NTSTATUS,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResultEx, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use super::super::{PowerRegistration, scan_usb_strict};
use super::{
    CollectionPath, GUID, Handle, HidD_GetHidGuid, HidSession, arrival, check_deadline,
    collection_paths_with, config_error, confirm_descriptor, discovery_error, last_error,
    matches_descriptor_with, power_generation, proven_parent, select_direct_owner,
    unique_collection, win_error,
};
use crate::hid::validate_collection_set;
use crate::{
    DirectHidError, DirectHidQuery, DirectHidTarget, EventReadOutcome, HidCollection,
    HidCollectionMatcher, HidCollectionRole, HidQueryError, HidQueueBudget, UsbId,
};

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
    let topology = Arc::new(TopologyWatch::new()?);
    let initial_generation = topology.generation();
    let (path, binding) = unique_path(model, collection, target, deadline)?;
    if topology.generation() != initial_generation {
        return Err(HidQueryError::Disconnected.into());
    }
    let send_slot = Cell::new(Some(Box::new(IoSlot::new(usize::from(
        collection.output_report_bytes,
    ))?)));
    let recv_slot = Cell::new(Some(Box::new(IoSlot::new(usize::from(
        collection.input_report_bytes,
    ))?)));
    let session = DirectHidSession {
        inner: path.open_with(
            model,
            collection,
            Some(binding),
            deadline,
            matches_descriptor,
        )?,
        topology,
        initial_generation,
        generation_guard: GenerationGuard::new(initial_generation),
        model,
        role: HidCollectionRole::Control,
        budget: HidCollectionRole::Control.default_queue_budget(),
        expected_input_ids: vec![collection.input_report_id],
        expected_output_ids: vec![collection.output_report_id],
        matcher: None,
        terminal: None,
        output_attempted: Cell::new(false),
        send_slot,
        recv_slot,
    };
    session.verify_full(deadline)?;
    Ok(session)
}

fn unique_owner_and_power(
    model: UsbId,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<(u32, u64, [u64; 2]), HidQueryError> {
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
    Ok((owner, owner_stamp, power))
}

fn unique_matcher_path(
    model: UsbId,
    matcher: &HidCollectionMatcher,
    owner: u32,
    owner_stamp: u64,
    power: [u64; 2],
    expected_collection_binding: Option<[u64; 8]>,
    deadline: Instant,
) -> Result<(CollectionPath, [u64; 8]), HidQueryError> {
    let inventory = scan_usb_strict(model).map_err(discovery_error)?;
    if !inventory.physical.get(&owner).is_some_and(Option::is_some) {
        return Err(HidQueryError::Disconnected);
    }
    let stub = HidCollection {
        interface_number: matcher.interface_number,
        usage_page: matcher.usage_page,
        usage: matcher.usage,
        input_report_bytes: matcher.input_report_bytes,
        output_report_bytes: matcher.output_report_bytes,
        input_report_id: matcher.input_report_id,
        output_report_id: matcher.output_report_id,
    };
    let mut paths = collection_paths_with(
        &[(owner, Ok(owner_stamp))].into(),
        model,
        stub,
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
    let candidates = paths.remove(&owner).unwrap_or_default();
    prove_path(
        candidates.into_iter().map(|candidate| {
            let candidate = candidate?;
            check_deadline(deadline)?;
            candidate.verify_attachment()?;
            let descriptor = Handle::open(&candidate.path, 0, 0)?;
            Ok(matches_matcher_descriptor(&descriptor, model, matcher)?.then_some(candidate))
        }),
        power,
        expected_collection_binding,
    )
}

struct OwnerContext {
    model: UsbId,
    owner: u32,
    owner_stamp: u64,
    power: [u64; 2],
    topology: Arc<TopologyWatch>,
    initial_generation: u64,
    deadline: Instant,
}

fn open_matcher_session(
    ctx: &OwnerContext,
    matcher: &HidCollectionMatcher,
    expected_binding: Option<[u64; 8]>,
) -> Result<DirectHidSession, DirectHidError> {
    let (path, binding) = unique_matcher_path(
        ctx.model,
        matcher,
        ctx.owner,
        ctx.owner_stamp,
        ctx.power,
        expected_binding,
        ctx.deadline,
    )?;
    if ctx.topology.generation() != ctx.initial_generation {
        return Err(HidQueryError::Disconnected.into());
    }
    let (path, handle) = path.open_with_matcher(
        ctx.model,
        matcher,
        binding,
        ctx.deadline,
        matches_matcher_descriptor,
    )?;
    let stub = HidCollection {
        interface_number: matcher.interface_number,
        usage_page: matcher.usage_page,
        usage: matcher.usage,
        input_report_bytes: matcher.input_report_bytes,
        output_report_bytes: matcher.output_report_bytes,
        input_report_id: matcher.input_report_id,
        output_report_id: matcher.output_report_id,
    };
    let send_slot = if matcher.output_report_bytes > 0 {
        Cell::new(Some(Box::new(IoSlot::new(usize::from(
            matcher.output_report_bytes,
        ))?)))
    } else {
        Cell::new(None)
    };
    let recv_slot = if matcher.input_report_bytes > 0 {
        Cell::new(Some(Box::new(IoSlot::new(usize::from(
            matcher.input_report_bytes,
        ))?)))
    } else {
        Cell::new(None)
    };
    let session = DirectHidSession {
        inner: HidSession {
            target: path,
            collection: stub,
            binding: Some(binding),
            handle,
            deadline: ctx.deadline,
        },
        topology: Arc::clone(&ctx.topology),
        initial_generation: ctx.initial_generation,
        generation_guard: GenerationGuard::new(ctx.initial_generation),
        model: ctx.model,
        role: matcher.role,
        budget: matcher.queue_budget(),
        expected_input_ids: matcher.effective_input_report_ids(),
        expected_output_ids: matcher.effective_output_report_ids(),
        matcher: Some(matcher.clone()),
        terminal: None,
        output_attempted: Cell::new(false),
        send_slot,
        recv_slot,
    };
    session.verify_full(ctx.deadline)?;
    Ok(session)
}

fn open_matcher_event_reader(
    ctx: &OwnerContext,
    matcher: &HidCollectionMatcher,
    expected_binding: Option<[u64; 8]>,
) -> Result<DirectHidEventReader, DirectHidError> {
    let (path, binding) = unique_matcher_path(
        ctx.model,
        matcher,
        ctx.owner,
        ctx.owner_stamp,
        ctx.power,
        expected_binding,
        ctx.deadline,
    )?;
    if ctx.topology.generation() != ctx.initial_generation {
        return Err(HidQueryError::Disconnected.into());
    }
    let (path, handle) = path.open_with_matcher(
        ctx.model,
        matcher,
        binding,
        ctx.deadline,
        matches_matcher_descriptor,
    )?;
    let stop = Arc::new(StopEvent::new()?);
    let slot = Box::new(IoSlot::new(usize::from(matcher.input_report_bytes))?);
    let reader = DirectHidEventReader {
        target: path,
        handle,
        binding,
        power: ctx.power,
        expected_input_ids: matcher.effective_input_report_ids(),
        expected_input_bytes: usize::from(matcher.input_report_bytes),
        topology: Arc::clone(&ctx.topology),
        initial_generation: ctx.initial_generation,
        generation_guard: GenerationGuard::new(ctx.initial_generation),
        budget: matcher.queue_budget(),
        stop,
        slot: Some(slot),
    };
    reader.verify_current()?;
    Ok(reader)
}

pub(crate) fn open_direct_hid_matcher(
    model: UsbId,
    matcher: &HidCollectionMatcher,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidSession, DirectHidError> {
    matcher.validate()?;
    if matcher.role == HidCollectionRole::EventPush {
        return Err(HidQueryError::InvalidReport.into());
    }
    check_deadline(deadline)?;
    let topology = Arc::new(TopologyWatch::new()?);
    let initial_generation = topology.generation();
    let (owner, owner_stamp, power) = unique_owner_and_power(model, target, deadline)?;
    let expected = match target {
        DirectHidTarget::Bound(b) => Some(b),
        DirectHidTarget::Discover | DirectHidTarget::Topology(_) => None,
    };
    let ctx = OwnerContext {
        model,
        owner,
        owner_stamp,
        power,
        topology,
        initial_generation,
        deadline,
    };
    open_matcher_session(&ctx, matcher, expected)
}

pub(crate) fn open_direct_hid_event_reader(
    model: UsbId,
    matcher: &HidCollectionMatcher,
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidEventReader, DirectHidError> {
    matcher.validate()?;
    if matcher.role != HidCollectionRole::EventPush {
        return Err(HidQueryError::InvalidReport.into());
    }
    check_deadline(deadline)?;
    let topology = Arc::new(TopologyWatch::new()?);
    let initial_generation = topology.generation();
    let (owner, owner_stamp, power) = unique_owner_and_power(model, target, deadline)?;
    let expected = match target {
        DirectHidTarget::Bound(b) => Some(b),
        DirectHidTarget::Discover | DirectHidTarget::Topology(_) => None,
    };
    let ctx = OwnerContext {
        model,
        owner,
        owner_stamp,
        power,
        topology,
        initial_generation,
        deadline,
    };
    open_matcher_event_reader(&ctx, matcher, expected)
}

pub(crate) fn open_direct_hid_set(
    model: UsbId,
    matchers: &[(String, HidCollectionMatcher)],
    target: DirectHidTarget<'_>,
    deadline: Instant,
) -> Result<DirectHidCollectionSet, DirectHidError> {
    validate_collection_set(matchers)?;
    check_deadline(deadline)?;
    let topology = Arc::new(TopologyWatch::new()?);
    let initial_generation = topology.generation();
    let (owner, owner_stamp, power) = unique_owner_and_power(model, target, deadline)?;
    let owner_binding = [
        u64::from(owner),
        owner_stamp,
        0,
        0,
        0,
        0,
        power[0],
        power[1],
    ];
    let ctx = OwnerContext {
        model,
        owner,
        owner_stamp,
        power,
        topology: Arc::clone(&topology),
        initial_generation,
        deadline,
    };
    let mut sessions = BTreeMap::new();
    let mut event_readers = BTreeMap::new();
    for (alias, matcher) in matchers {
        if matcher.role == HidCollectionRole::EventPush {
            let reader = open_matcher_event_reader(&ctx, matcher, None)?;
            let b = reader.binding();
            if b[0..2] != owner_binding[0..2] || b[6..8] != power {
                return Err(HidQueryError::Disconnected.into());
            }
            event_readers.insert(alias.clone(), reader);
        } else {
            let session = open_matcher_session(&ctx, matcher, None)?;
            let b = session.binding();
            if b[0..2] != owner_binding[0..2] || b[6..8] != power {
                return Err(HidQueryError::Disconnected.into());
            }
            sessions.insert(alias.clone(), session);
        }
    }
    if topology.generation() != initial_generation {
        return Err(HidQueryError::Disconnected.into());
    }
    Ok(DirectHidCollectionSet {
        owner_binding,
        topology,
        initial_generation,
        sessions,
        event_readers,
    })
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

fn matches_matcher_caps(
    matcher: &HidCollectionMatcher,
    usage_page: u16,
    usage: u16,
    input_bytes: u16,
    output_bytes: u16,
    feature_bytes: u16,
) -> bool {
    !matcher.is_os_exclusive_tlc()
        && (usage_page, usage, input_bytes, output_bytes, feature_bytes)
            == (
                matcher.usage_page,
                matcher.usage,
                matcher.input_report_bytes,
                matcher.output_report_bytes,
                matcher.feature_report_bytes,
            )
}

fn matches_matcher_descriptor(
    handle: &Handle,
    model: UsbId,
    matcher: &HidCollectionMatcher,
) -> Result<bool, HidQueryError> {
    if matcher.is_os_exclusive_tlc() {
        return Err(HidQueryError::InvalidReport);
    }
    let stub = HidCollection {
        interface_number: matcher.interface_number,
        usage_page: matcher.usage_page,
        usage: matcher.usage,
        input_report_bytes: matcher.input_report_bytes,
        output_report_bytes: matcher.output_report_bytes,
        input_report_id: matcher.input_report_id,
        output_report_id: matcher.output_report_id,
    };
    matches_descriptor_with(handle, model, stub, |preparsed, caps| {
        if !matches_matcher_caps(
            matcher,
            caps.UsagePage,
            caps.Usage,
            caps.InputReportByteLength,
            caps.OutputReportByteLength,
            caps.FeatureReportByteLength,
        ) {
            return Ok(false);
        }
        matches_matcher_report_ids(
            matcher,
            |kind, id, len| {
                let mut bytes = vec![0u8; usize::from(len)];
                // SAFETY: preparsed descriptor and scratch are live; parser does no report I/O.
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
            |kind| {
                let (buttons, values) = if kind == HidP_Input {
                    (caps.NumberInputButtonCaps, caps.NumberInputValueCaps)
                } else if kind == HidP_Output {
                    (caps.NumberOutputButtonCaps, caps.NumberOutputValueCaps)
                } else {
                    (caps.NumberFeatureButtonCaps, caps.NumberFeatureValueCaps)
                };
                preparsed.report_ids(kind, buttons, values)
            },
        )
    })
}

/// Validates every declared Input, Output, and Feature Report ID while working
/// around the observed Windows 11 `hid.dll` quirk where `HidP_InitializeReportForID`
/// for `HidP_Output`/`HidP_Feature` validates against Input report IDs when Input
/// caps exist.
fn matches_matcher_report_ids(
    matcher: &HidCollectionMatcher,
    mut initialize: impl FnMut(HIDP_REPORT_TYPE, u8, u16) -> NTSTATUS,
    mut capability_ids: impl FnMut(HIDP_REPORT_TYPE) -> Result<Vec<u8>, HidQueryError>,
) -> Result<bool, HidQueryError> {
    let input_caps = if matcher.input_report_bytes > 0 {
        capability_ids(HidP_Input)?
    } else {
        Vec::new()
    };
    let check_direction =
        |kind: HIDP_REPORT_TYPE,
         bytes: u16,
         expected: &[u8],
         cap_ids: &[u8],
         input_caps: &[u8],
         initialize: &mut dyn FnMut(HIDP_REPORT_TYPE, u8, u16) -> NTSTATUS| {
            if bytes == 0 {
                return Ok(true);
            }
            for &id in expected {
                if cap_ids.contains(&id) {
                    continue;
                }
                match initialize(kind, id, bytes) {
                    HIDP_STATUS_SUCCESS => {
                        // On Windows 11, Output/Feature init can falsely report SUCCESS
                        // for an ID that exists only in Input caps.
                        if kind != HidP_Input && !cap_ids.is_empty() && input_caps.contains(&id) {
                            return Ok(false);
                        }
                    }
                    HIDP_STATUS_REPORT_DOES_NOT_EXIST => return Ok(false),
                    status => return Err(win_error("HidP_InitializeReportForID", status as u32)),
                }
            }
            Ok(true)
        };

    let input_expected = matcher.effective_input_report_ids();
    if !check_direction(
        HidP_Input,
        matcher.input_report_bytes,
        &input_expected,
        &input_caps,
        &input_caps,
        &mut initialize,
    )? {
        return Ok(false);
    }

    if matcher.output_report_bytes > 0 {
        let output_caps = capability_ids(HidP_Output)?;
        let output_expected = matcher.effective_output_report_ids();
        if !check_direction(
            HidP_Output,
            matcher.output_report_bytes,
            &output_expected,
            &output_caps,
            &input_caps,
            &mut initialize,
        )? {
            return Ok(false);
        }
    }

    if matcher.feature_report_bytes > 0 {
        let feature_caps = capability_ids(HidP_Feature)?;
        let feature_expected = matcher.effective_feature_report_ids();
        if !check_direction(
            HidP_Feature,
            matcher.feature_report_bytes,
            &feature_expected,
            &feature_caps,
            &input_caps,
            &mut initialize,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

struct GenerationGuard {
    verified: Cell<u64>,
}

impl GenerationGuard {
    fn new(initial: u64) -> Self {
        Self {
            verified: Cell::new(initial),
        }
    }

    fn check(
        &self,
        current: u64,
        force_full: bool,
        verify_attachment: impl FnOnce() -> Result<(), DirectHidError>,
    ) -> Result<(), DirectHidError> {
        if !force_full && current == self.verified.get() {
            return Ok(());
        }
        verify_attachment()?;
        self.verified.set(current);
        Ok(())
    }
}

pub(crate) struct DirectHidSession {
    inner: HidSession,
    topology: Arc<TopologyWatch>,
    initial_generation: u64,
    generation_guard: GenerationGuard,
    model: UsbId,
    role: HidCollectionRole,
    budget: HidQueueBudget,
    expected_input_ids: Vec<u8>,
    expected_output_ids: Vec<u8>,
    matcher: Option<HidCollectionMatcher>,
    terminal: Option<DirectHidError>,
    output_attempted: Cell<bool>,
    send_slot: Cell<Option<Box<IoSlot>>>,
    recv_slot: Cell<Option<Box<IoSlot>>>,
}

pub(crate) struct StopEvent {
    handle: Handle,
}

// Win32 manual-reset event handles are safe to signal from any thread.
unsafe impl Send for StopEvent {}
unsafe impl Sync for StopEvent {}

impl StopEvent {
    fn new() -> Result<Self, HidQueryError> {
        Ok(Self {
            handle: Handle::event()?,
        })
    }

    fn signal(&self) {
        // SAFETY: self uniquely owns a live manual-reset event handle.
        unsafe { SetEvent(self.handle.0) };
    }

    fn is_signaled(&self) -> bool {
        // SAFETY: zero-timeout poll of a live manual-reset event handle.
        unsafe { WaitForSingleObject(self.handle.0, 0) == WAIT_OBJECT_0 }
    }
}

#[derive(Clone)]
pub(crate) struct HidEventStopHandle {
    stop: Arc<StopEvent>,
}

impl HidEventStopHandle {
    pub(crate) fn stop(&self) {
        self.stop.signal();
    }
}

// SAFETY: DirectHidEventReader uniquely owns its HID handle and IoSlot;
// TopologyWatch exposes only atomic generation loads and unregisters once on final Arc drop.
unsafe impl Send for DirectHidEventReader {}

pub(crate) struct DirectHidEventReader {
    target: CollectionPath,
    handle: Handle,
    binding: [u64; 8],
    power: [u64; 2],
    expected_input_ids: Vec<u8>,
    expected_input_bytes: usize,
    topology: Arc<TopologyWatch>,
    initial_generation: u64,
    generation_guard: GenerationGuard,
    budget: HidQueueBudget,
    stop: Arc<StopEvent>,
    slot: Option<Box<IoSlot>>,
}

impl DirectHidEventReader {
    pub(crate) fn binding(&self) -> [u64; 8] {
        self.binding
    }

    pub(crate) fn budget(&self) -> HidQueueBudget {
        self.budget
    }

    pub(crate) fn stop_handle(&self) -> HidEventStopHandle {
        HidEventStopHandle {
            stop: Arc::clone(&self.stop),
        }
    }

    pub(crate) fn verify_current(&self) -> Result<(), DirectHidError> {
        self.verify_generation(true)
    }

    fn verify_generation(&self, force_full: bool) -> Result<(), DirectHidError> {
        let current = self.topology.generation();
        self.generation_guard.check(current, force_full, || {
            self.target.verify_attachment()?;
            self.target
                .attachment
                .verify_binding(power_generation()?, self.binding)?;
            if power_generation()? != self.power {
                return Err(HidQueryError::Disconnected.into());
            }
            Ok(())
        })?;
        if current != self.initial_generation
            || self.topology.generation() != self.initial_generation
        {
            return Err(HidQueryError::Disconnected.into());
        }
        Ok(())
    }

    pub(crate) fn wait_next_report(
        &mut self,
        timeout: Duration,
    ) -> Result<EventReadOutcome, DirectHidError> {
        if self.stop.is_signaled() {
            return Ok(EventReadOutcome::Stopped);
        }
        self.verify_generation(false)?;
        let deadline = Instant::now() + timeout;
        let mut skipped = 0usize;
        loop {
            if self.stop.is_signaled() {
                return Ok(EventReadOutcome::Stopped);
            }
            let mut slot = self.slot.take().ok_or(DirectHidError::CleanupPending)?;
            if let Err(error) = slot.reset_overlapped() {
                self.slot = Some(slot);
                return Err(error.into());
            }
            let start = slot.start(&self.handle, Wait::Input);
            if let Err(code) = start
                && code != ERROR_IO_PENDING
            {
                self.slot = Some(slot);
                self.verify_generation(true)?;
                return Err(win_error("ReadFile", code).into());
            }
            let completed = if start.is_ok() {
                let mut count = 0u32;
                let ok = unsafe {
                    GetOverlappedResultEx(self.handle.0, slot.state.get(), &mut count, 0, 0)
                };
                if ok != 0 {
                    Ok(Some(count))
                } else {
                    Err(last_error())
                }
            } else {
                let wait_ms = remaining_ms(deadline);
                let handles = [slot.event.0, self.stop.handle.0];
                // SAFETY: both event handles remain valid until completion or reaped cancel.
                let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, wait_ms) };
                if wait == WAIT_OBJECT_0 {
                    let mut count = 0u32;
                    let ok = unsafe {
                        GetOverlappedResultEx(self.handle.0, slot.state.get(), &mut count, 0, 0)
                    };
                    if ok != 0 {
                        Ok(Some(count))
                    } else {
                        Err(last_error())
                    }
                } else if wait == WAIT_OBJECT_0 + 1 {
                    let reap_deadline = Instant::now() + Duration::from_secs(1);
                    match slot.cancel_and_reap(&self.handle, reap_deadline) {
                        Ok((returned, _)) => {
                            self.slot = Some(returned);
                            return Ok(EventReadOutcome::Stopped);
                        }
                        Err(cleanup_err) => return Err(cleanup_err),
                    }
                } else if wait == WAIT_TIMEOUT {
                    let reap_deadline = Instant::now() + Duration::from_secs(1);
                    match slot.cancel_and_reap(&self.handle, reap_deadline) {
                        Ok((returned, evidence)) => {
                            slot = returned;
                            match evidence.completion {
                                Ok(count) => Ok(Some(count)),
                                Err(ERROR_OPERATION_ABORTED) => Ok(None),
                                Err(code) => Err(code),
                            }
                        }
                        Err(cleanup_err) => return Err(cleanup_err),
                    }
                } else {
                    let code = last_error();
                    let reap_deadline = Instant::now() + Duration::from_secs(1);
                    if let Ok((returned, _)) = slot.cancel_and_reap(&self.handle, reap_deadline) {
                        self.slot = Some(returned);
                    }
                    return Err(win_error("WaitForMultipleObjects", code).into());
                }
            };
            let count = match completed {
                Ok(Some(count)) => count as usize,
                Ok(None) => {
                    self.slot = Some(slot);
                    return Ok(EventReadOutcome::Timeout);
                }
                Err(code) => {
                    self.slot = Some(slot);
                    self.verify_generation(true)?;
                    return Err(win_error("ReadFile", code).into());
                }
            };
            self.verify_generation(false)?;
            let slice = {
                // SAFETY: transfer completed cleanly; no OS reference remains.
                let buf = unsafe { &*slot.buffer.get() };
                buf.get(..count).map(<[u8]>::to_vec)
            };
            self.slot = Some(slot);
            let Some(bytes) = slice else {
                return Err(HidQueryError::InvalidReport.into());
            };
            if bytes.is_empty() || bytes.len() > self.expected_input_bytes {
                return Err(HidQueryError::InvalidReport.into());
            }
            if self.expected_input_ids.contains(&bytes[0]) {
                if bytes.len() != self.expected_input_bytes {
                    return Err(HidQueryError::InvalidReport.into());
                }
                return Ok(EventReadOutcome::Report(bytes));
            }
            skipped += 1;
            if skipped >= self.budget.max_candidates || Instant::now() >= deadline {
                return Ok(EventReadOutcome::Timeout);
            }
        }
    }
}

pub(crate) struct DirectHidCollectionSet {
    owner_binding: [u64; 8],
    topology: Arc<TopologyWatch>,
    initial_generation: u64,
    sessions: BTreeMap<String, DirectHidSession>,
    event_readers: BTreeMap<String, DirectHidEventReader>,
}

impl DirectHidCollectionSet {
    pub(crate) fn owner_binding(&self) -> [u64; 8] {
        self.owner_binding
    }

    pub(crate) fn aliases(&self) -> Vec<&str> {
        self.sessions
            .keys()
            .chain(self.event_readers.keys())
            .map(String::as_str)
            .collect()
    }

    pub(crate) fn take_session(&mut self, alias: &str) -> Option<DirectHidSession> {
        self.sessions.remove(alias)
    }

    pub(crate) fn take_event_reader(&mut self, alias: &str) -> Option<DirectHidEventReader> {
        self.event_readers.remove(alias)
    }

    pub(crate) fn verify_current(&self) -> Result<(), DirectHidError> {
        if self.topology.generation() != self.initial_generation {
            return Err(HidQueryError::Disconnected.into());
        }
        for session in self.sessions.values() {
            session.verify_current()?;
        }
        for reader in self.event_readers.values() {
            reader.verify_current()?;
        }
        Ok(())
    }
}

impl DirectHidSession {
    pub(crate) fn binding(&self) -> [u64; 8] {
        self.inner.binding()
    }

    pub(crate) fn verify_current(&self) -> Result<(), DirectHidError> {
        self.verify_generation(true)
    }

    fn verify_generation(&self, force_full: bool) -> Result<(), DirectHidError> {
        if let Some(error) = self.terminal {
            return Err(error);
        }
        check_deadline(self.inner.deadline)?;
        let current = self.topology.generation();
        self.generation_guard.check(current, force_full, || {
            self.inner.verify_attachment().map_err(Into::into)
        })?;
        let after = self.topology.generation();
        if current != self.initial_generation || after != self.initial_generation {
            // Ensure attachment was checked at least once on generation change
            // before failing closed against transient topology changes.
            if current == self.initial_generation {
                self.inner.verify_attachment()?;
            }
            return Err(HidQueryError::Disconnected.into());
        }
        Ok(check_deadline(self.inner.deadline)?)
    }

    fn verify_full(&self, deadline: Instant) -> Result<(), DirectHidError> {
        self.verify_generation(true)?;
        Ok(check_deadline(deadline)?)
    }

    fn verify_steady(&self, deadline: Instant) -> Result<(), DirectHidError> {
        self.verify_generation(false)?;
        Ok(check_deadline(deadline)?)
    }

    pub(crate) fn verify_unique(&self) -> Result<(), DirectHidError> {
        self.verify_unique_at(self.inner.deadline)
    }

    fn verify_unique_at(&self, deadline: Instant) -> Result<(), DirectHidError> {
        self.verify_full(deadline)?;
        let (path, _) = if let Some(matcher) = &self.matcher {
            let binding = self.binding();
            unique_matcher_path(
                self.model,
                matcher,
                u32::try_from(binding[0]).map_err(|_| HidQueryError::Disconnected)?,
                binding[1],
                [binding[6], binding[7]],
                Some(binding),
                deadline,
            )?
        } else {
            let target = DirectHidTarget::Bound(self.binding());
            unique_path(self.model, self.inner.collection, target, deadline)?
        };
        if path.path != self.inner.target.path {
            return Err(HidQueryError::Disconnected.into());
        }
        self.verify_full(deadline)
    }

    pub(crate) fn send(
        &mut self,
        request: &[u8],
        deadline: Instant,
        output_may_have_submitted: &mut bool,
    ) -> Result<(), DirectHidError> {
        if self.role == HidCollectionRole::EventPush || self.expected_output_ids.is_empty() {
            return Err(HidQueryError::InvalidReport.into());
        }
        let deadline = deadline.min(self.inner.report_deadline());
        let result = self.send_output(request, deadline, output_may_have_submitted);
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
        if self.role == HidCollectionRole::EventPush
            || self.expected_output_ids.is_empty()
            || self.expected_input_ids.is_empty()
        {
            return Err(HidQueryError::InvalidReport.into());
        }
        let deadline = deadline.min(self.inner.report_deadline());
        let collection = self.inner.collection;
        let expected_input_ids = self.expected_input_ids.clone();
        let budget = self.budget;
        let result = query_frames_with(
            &expected_input_ids,
            collection.input_report_bytes,
            budget,
            remaining_input,
            |wait, consumed, inspect| self.read_frame(wait, deadline, consumed, inspect),
            || self.send_output(request, deadline, output_may_have_submitted),
            accepts,
        )
        .and_then(|reply| {
            match reply {
                DirectHidQuery::Matched(_) => self.verify_full(deadline)?,
                DirectHidQuery::CleanInputTimeout => self.verify_generation(false)?,
            }
            Ok(reply)
        });
        if let Err(error) = result {
            self.terminal = Some(error);
        }
        result
    }

    fn send_output(
        &self,
        request: &[u8],
        deadline: Instant,
        output_may_have_submitted: &mut bool,
    ) -> Result<(), DirectHidError> {
        let expected_bytes = u32::from(self.inner.collection.output_report_bytes);
        let mut slot = self
            .send_slot
            .take()
            .ok_or(DirectHidError::CleanupPending)?;
        if let Err(error) = slot.fill_output_allowed(
            self.inner.collection.input_report_bytes,
            self.inner.collection.output_report_bytes,
            &self.expected_output_ids,
            request,
        ) {
            self.send_slot.set(Some(slot));
            return Err(error);
        }
        let result = self.execute_slot(
            slot,
            Wait::Output,
            deadline,
            output_may_have_submitted,
            |outcome, _| Ok(outcome),
        );
        match result {
            Ok((slot, outcome)) => {
                self.send_slot.set(Some(slot));
                require_complete_output(outcome, expected_bytes)
            }
            Err((slot, error)) => {
                if let Some(slot) = slot {
                    self.send_slot.set(Some(slot));
                }
                Err(error)
            }
        }
    }

    fn read_frame(
        &self,
        wait: Wait,
        deadline: Instant,
        consumed: &mut bool,
        inspect: &mut dyn FnMut(&[u8]) -> Result<ReadOutcome, DirectHidError>,
    ) -> Result<ReadOutcome, DirectHidError> {
        let slot = self
            .recv_slot
            .take()
            .ok_or(DirectHidError::CleanupPending)?;
        let result =
            self.execute_slot(
                slot,
                wait,
                deadline,
                consumed,
                |outcome, buffer| match outcome {
                    Transfer::QueueEmpty => Ok(ReadOutcome::QueueEmpty),
                    Transfer::CleanInputTimeout => Ok(ReadOutcome::CleanInputTimeout),
                    Transfer::Complete(count) => {
                        let count = count as usize;
                        let slice = buffer
                            .get(..count)
                            .ok_or(DirectHidError::Transport(HidQueryError::InvalidReport))?;
                        inspect(slice)
                    }
                },
            );
        match result {
            Ok((slot, outcome)) => {
                self.recv_slot.set(Some(slot));
                Ok(outcome)
            }
            Err((slot, error)) => {
                if let Some(slot) = slot {
                    self.recv_slot.set(Some(slot));
                }
                Err(error)
            }
        }
    }

    fn execute_slot<T>(
        &self,
        mut slot: Box<IoSlot>,
        wait: Wait,
        deadline: Instant,
        report_accounted: &mut bool,
        on_complete: impl FnOnce(Transfer, &[u8]) -> Result<T, DirectHidError>,
    ) -> SlotResult<T> {
        if let Err(error) = slot.reset_overlapped() {
            return Err((Some(slot), error.into()));
        }
        let start = match wait {
            Wait::Output => start_output(
                &self.output_attempted,
                || self.verify_unique_at(deadline),
                || self.verify_full(deadline),
                || {
                    *report_accounted = true;
                    slot.start(&self.inner.handle, wait)
                },
            ),
            Wait::Queued | Wait::Input => self
                .verify_steady(deadline)
                .map(|()| slot.start(&self.inner.handle, wait)),
        };
        let start = match start {
            Ok(start) => start,
            Err(error) => return Err((Some(slot), error)),
        };
        if start.is_ok() {
            *report_accounted = true;
        } else if let Err(code) = start
            && code != ERROR_IO_PENDING
        {
            if let Err(error) = self.verify_full(deadline) {
                return Err((Some(slot), error));
            }
            return Err((Some(slot), win_error(wait.operation(), code).into()));
        }
        if let Err(error) = self.verify_steady(deadline) {
            if start == Err(ERROR_IO_PENDING) {
                match slot.cancel_and_reap(&self.inner.handle, self.inner.deadline) {
                    Ok((returned, evidence)) => {
                        *report_accounted |= evidence.completion.is_ok();
                        return Err((Some(returned), error));
                    }
                    Err(cleanup_err) => return Err((None, cleanup_err)),
                }
            }
            return Err((Some(slot), error));
        }
        let millis = match wait {
            Wait::Queued => 0,
            Wait::Input | Wait::Output => remaining_ms(deadline),
        };
        let completed = slot.wait(&self.inner.handle, millis);
        let needs_full_recheck = completed.is_err()
            && !(matches!(wait, Wait::Queued) && completed == Err(ERROR_IO_INCOMPLETE));
        let after_wait = self.verify_generation(needs_full_recheck);
        let outcome = match completed {
            Ok(count) => {
                *report_accounted = true;
                Ok(Transfer::Complete(count))
            }
            Err(code) if start == Err(ERROR_IO_PENDING) => {
                let evidence;
                (slot, evidence) =
                    match slot.cancel_and_reap(&self.inner.handle, self.inner.deadline) {
                        Ok(pair) => pair,
                        Err(cleanup_err) => return Err((None, cleanup_err)),
                    };
                *report_accounted |= evidence.completion.is_ok();
                after_cancel(wait, code, evidence.requested, evidence.completion)
            }
            Err(code) => Err(win_error(wait.operation(), code).into()),
        };
        // A timeout that ends only the response wait is the sole outcome
        // permitted past the exchange deadline. It still needs a live target
        // and remaining worker time.
        if let Err(error) = after_wait {
            return Err((Some(slot), error));
        }
        if let Err(error) = self.verify_generation(needs_full_recheck) {
            return Err((Some(slot), error));
        }
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => return Err((Some(slot), error)),
        };
        if outcome != Transfer::CleanInputTimeout
            && let Err(error) = check_deadline(deadline)
        {
            return Err((Some(slot), error.into()));
        }
        // SAFETY: the I/O operation has completed or been reaped, so no OS
        // reference to `slot.buffer` exists while inspecting it.
        let value = {
            let buffer = unsafe { &*slot.buffer.get() };
            on_complete(outcome, buffer)
        };
        match value {
            Ok(value) => Ok((slot, value)),
            Err(error) => Err((Some(slot), error)),
        }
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

type SlotResult<T> = Result<(Box<IoSlot>, T), (Option<Box<IoSlot>>, DirectHidError)>;

/// Pre-allocated overlapped event and fixed report buffer reused across frames.
/// Wrapped in `Option<Box<IoSlot>>` so a `CleanupPending` fault can pin the
/// allocation without risking use-after-free on drop.
struct IoSlot {
    state: UnsafeCell<OVERLAPPED>,
    event: Handle,
    buffer: UnsafeCell<Vec<u8>>,
}

impl IoSlot {
    fn new(capacity: usize) -> Result<Self, HidQueryError> {
        let event = Handle::event()?;
        Ok(Self {
            state: UnsafeCell::new(OVERLAPPED {
                hEvent: event.0,
                ..Default::default()
            }),
            event,
            buffer: UnsafeCell::new(vec![0u8; capacity]),
        })
    }

    fn reset_overlapped(&mut self) -> Result<(), HidQueryError> {
        // SAFETY: exclusive `&mut self` guarantees no in-flight kernel read/write.
        if unsafe { ResetEvent(self.event.0) } == 0 {
            return Err(win_error("ResetEvent", last_error()));
        }
        *self.state.get_mut() = OVERLAPPED {
            hEvent: self.event.0,
            ..Default::default()
        };
        Ok(())
    }

    #[cfg(test)]
    fn fill_output(
        &mut self,
        collection: HidCollection,
        request: &[u8],
    ) -> Result<(), DirectHidError> {
        self.fill_output_allowed(
            collection.input_report_bytes,
            collection.output_report_bytes,
            &[collection.output_report_id],
            request,
        )
    }

    fn fill_output_allowed(
        &mut self,
        input_report_bytes: u16,
        output_report_bytes: u16,
        allowed_output_ids: &[u8],
        request: &[u8],
    ) -> Result<(), DirectHidError> {
        let len = usize::from(output_report_bytes);
        let Some(&first) = request.first() else {
            return Err(HidQueryError::InvalidReport.into());
        };
        if (input_report_bytes == 0 && output_report_bytes == 0)
            || len == 0
            || !allowed_output_ids.contains(&first)
            || request.len() > len
        {
            return Err(HidQueryError::InvalidReport.into());
        }
        let buf = self.buffer.get_mut();
        debug_assert_eq!(buf.len(), len);
        buf[..request.len()].copy_from_slice(request);
        buf[request.len()..].fill(0);
        Ok(())
    }

    fn start(&self, handle: &Handle, wait: Wait) -> Result<(), u32> {
        #[cfg(test)]
        super::probe::report(wait.operation());
        // SAFETY: this is the only access to the owned buffer before the
        // transfer. There will be no further access until completion.
        let (bytes, count) = unsafe {
            let bytes = &mut *self.buffer.get();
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

#[cfg(test)]
const MAX_DRAIN: usize = 32;
#[cfg(test)]
const MAX_CANDIDATES: usize = 32;

enum ReadOutcome {
    QueueEmpty,
    CleanInputTimeout,
    Consumed,
    Matched(Vec<u8>),
}

#[cfg(test)]
fn query_frames(
    collection: HidCollection,
    remaining: &mut usize,
    read: impl FnMut(
        Wait,
        &mut bool,
        &mut dyn FnMut(&[u8]) -> Result<ReadOutcome, DirectHidError>,
    ) -> Result<ReadOutcome, DirectHidError>,
    write: impl FnOnce() -> Result<(), DirectHidError>,
    accepts: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<DirectHidQuery, DirectHidError> {
    let budget = HidQueueBudget {
        max_drain: MAX_DRAIN,
        max_candidates: MAX_CANDIDATES,
        max_pending_events: 0,
    };
    query_frames_with(
        &[collection.input_report_id],
        collection.input_report_bytes,
        budget,
        remaining,
        read,
        write,
        accepts,
    )
}

fn query_frames_with(
    expected_input_ids: &[u8],
    input_report_bytes: u16,
    budget: HidQueueBudget,
    remaining: &mut usize,
    mut read: impl FnMut(
        Wait,
        &mut bool,
        &mut dyn FnMut(&[u8]) -> Result<ReadOutcome, DirectHidError>,
    ) -> Result<ReadOutcome, DirectHidError>,
    write: impl FnOnce() -> Result<(), DirectHidError>,
    accepts: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<DirectHidQuery, DirectHidError> {
    let mut empty = false;
    for _ in 0..budget.max_drain {
        let outcome = read_with_budget(
            expected_input_ids,
            input_report_bytes,
            Wait::Queued,
            remaining,
            &mut read,
            &mut |_| Ok(ReadOutcome::Consumed),
        )?;
        match outcome {
            ReadOutcome::QueueEmpty => {
                empty = true;
                break;
            }
            ReadOutcome::Consumed => {}
            ReadOutcome::CleanInputTimeout | ReadOutcome::Matched(_) => {
                return Err(HidQueryError::InvalidReport.into());
            }
        }
    }
    if !empty {
        // The queue is unproven after a saturated drain. Never consume past
        // the role-graded drain limit or issue a query against unproven queue state.
        return Err(DirectHidError::InputBudgetExceeded);
    }
    write()?;
    for _ in 0..budget.max_candidates {
        let outcome = read_with_budget(
            expected_input_ids,
            input_report_bytes,
            Wait::Input,
            remaining,
            &mut read,
            &mut |slice| {
                if expected_input_ids.contains(&slice[0]) && accepts(slice) {
                    Ok(ReadOutcome::Matched(slice.to_vec()))
                } else {
                    Ok(ReadOutcome::Consumed)
                }
            },
        )?;
        match outcome {
            ReadOutcome::Matched(buffer) => return Ok(DirectHidQuery::Matched(buffer)),
            ReadOutcome::Consumed => {}
            ReadOutcome::CleanInputTimeout => return Ok(DirectHidQuery::CleanInputTimeout),
            ReadOutcome::QueueEmpty => return Err(HidQueryError::InvalidReport.into()),
        }
    }
    Err(DirectHidError::InputBudgetExceeded)
}

fn read_with_budget(
    expected_input_ids: &[u8],
    input_report_bytes: u16,
    wait: Wait,
    remaining: &mut usize,
    read: impl FnOnce(
        Wait,
        &mut bool,
        &mut dyn FnMut(&[u8]) -> Result<ReadOutcome, DirectHidError>,
    ) -> Result<ReadOutcome, DirectHidError>,
    on_frame: &mut dyn FnMut(&[u8]) -> Result<ReadOutcome, DirectHidError>,
) -> Result<ReadOutcome, DirectHidError> {
    if *remaining == 0 {
        return Err(DirectHidError::InputBudgetExceeded);
    }
    let expected_len = usize::from(input_report_bytes);
    let mut consumed = false;
    let result = read(wait, &mut consumed, &mut |slice| {
        if slice.is_empty()
            || slice.len() > expected_len
            || (expected_input_ids.contains(&slice[0]) && slice.len() != expected_len)
        {
            return Err(HidQueryError::InvalidReport.into());
        }
        on_frame(slice)
    });
    if consumed {
        *remaining -= 1;
    }
    result
}

struct TopologyWatch {
    _usb: InterfaceNotification,
    _hid: InterfaceNotification,
    _power: PowerRegistration,
    generation: Arc<AtomicU64>,
}

// SAFETY: TopologyWatch exposes only lock-free AtomicU64 reads; Windows notification
// handles are unregistered exactly once when the final Arc reference drops.
unsafe impl Send for TopologyWatch {}
unsafe impl Sync for TopologyWatch {}

impl TopologyWatch {
    fn new() -> Result<Self, HidQueryError> {
        let generation = Arc::new(AtomicU64::new(0));
        let mut guid = GUID::default();
        // SAFETY: Windows fills the live HID interface class GUID.
        unsafe { HidD_GetHidGuid(&mut guid) };
        let usb = InterfaceNotification::register(GUID_DEVINTERFACE_USB_DEVICE, &generation)?;
        let hid = InterfaceNotification::register(guid, &generation)?;
        let power = PowerRegistration::register_counter(&generation).map_err(|err| {
            win_error(
                "PowerRegisterSuspendResumeNotification",
                err.raw_os_error().unwrap_or(1) as u32,
            )
        })?;
        Ok(Self {
            _usb: usb,
            _hid: hid,
            _power: power,
            generation,
        })
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}

struct InterfaceNotification {
    handle: HCMNOTIFICATION,
    context: *const AtomicU64,
}

impl InterfaceNotification {
    fn register(guid: GUID, generation: &Arc<AtomicU64>) -> Result<Self, HidQueryError> {
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface = CM_NOTIFY_FILTER_0_0 { ClassGuid: guid };
        let context = Arc::into_raw(Arc::clone(generation));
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
    unsafe { (*context.cast::<AtomicU64>()).fetch_add(1, Ordering::Release) };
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
