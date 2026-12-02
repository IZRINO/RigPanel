use std::cell::RefCell;

#[derive(Default, Debug)]
pub(super) struct Calls {
    pub desired_access: Vec<u32>,
    pub report_reads: usize,
    pub report_writes: usize,
}

thread_local! {
    static CALLS: RefCell<Option<Calls>> = const { RefCell::new(None) };
}

pub(super) fn observe<T>(run: impl FnOnce() -> T) -> (T, Calls) {
    struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            CALLS.with(|calls| calls.take());
        }
    }

    assert!(
        CALLS
            .with(|calls| calls.replace(Some(Calls::default())))
            .is_none()
    );
    let _reset = Reset;
    let result = run();
    (result, CALLS.with(|calls| calls.take().unwrap()))
}

pub(super) fn opened(access: u32) {
    CALLS.with_borrow_mut(|calls| {
        if let Some(calls) = calls {
            calls.desired_access.push(access);
        }
    });
}

pub(super) fn report(operation: &str) {
    CALLS.with_borrow_mut(|calls| {
        if let Some(calls) = calls {
            match operation {
                "ReadFile" => calls.report_reads += 1,
                "WriteFile" => calls.report_writes += 1,
                _ => panic!("unclassified HID report operation"),
            }
        }
    });
}
