use rigpanel_plugin_api::{
    CapabilityError, FIRMWARE_VERSION, FirmwareVersion, Unit, Value, ValueSpec,
};

#[test]
fn firmware_version_preserves_numeric_fields_and_rejects_malformed_readback() {
    let version = FirmwareVersion::parse("0.10").unwrap();
    let value: Value = version.into();
    assert_eq!(FIRMWARE_VERSION.validate(&value), Ok(()));
    assert_eq!(FirmwareVersion::try_from(&value).unwrap().as_str(), "0.10");

    let max_length = "1".repeat(32);
    let value: Value = FirmwareVersion::parse(&max_length).unwrap().into();
    assert_eq!(FIRMWARE_VERSION.validate(&value), Ok(()));

    for malformed in ["", ".5", "0.", "0..5", " 0.5", "0.5\n", "０.５", "v0.5"] {
        assert_eq!(
            FirmwareVersion::parse(malformed),
            Err(CapabilityError::ConstraintViolation)
        );
    }
    let overlong = "1".repeat(33);
    assert_eq!(
        FirmwareVersion::parse(&overlong),
        Err(CapabilityError::ConstraintViolation)
    );
    for invalid in [
        Value::FirmwareVersion("0..5".into()),
        Value::FirmwareVersion(overlong),
        Value::Choice("0.5".into()),
    ] {
        assert_eq!(
            FIRMWARE_VERSION.validate(&invalid),
            Err(CapabilityError::ConstraintViolation)
        );
        assert_eq!(
            FirmwareVersion::try_from(&invalid),
            Err(CapabilityError::ConstraintViolation)
        );
    }
}

#[test]
fn integer_bounds_and_steps_reject_instead_of_rounding() {
    let spec = ValueSpec::Integer {
        unit: Unit::Count,
        min: -4,
        max: 8,
        step: 3,
    };
    for n in [-4, -1, 8] {
        assert_eq!(spec.validate(&Value::Integer(n)), Ok(()));
    }
    for n in [-5, 0, 7, 9] {
        assert_eq!(
            spec.validate(&Value::Integer(n)),
            Err(CapabilityError::ConstraintViolation)
        );
    }
    for step in [0, -1] {
        let invalid = ValueSpec::Integer {
            unit: Unit::Count,
            min: 0,
            max: 1,
            step,
        };
        assert_eq!(
            invalid.validate(&Value::Integer(0)),
            Err(CapabilityError::InvalidDescriptor)
        );
    }
    let wide = ValueSpec::Integer {
        unit: Unit::Count,
        min: i64::MIN,
        max: i64::MAX,
        step: 3,
    };
    assert_eq!(wide.validate(&Value::Integer(i64::MAX)), Ok(()));
}

#[test]
fn nested_records_validate_choices_and_list_limits_without_dropping_fields() {
    let spec = ValueSpec::Record(&[
        ("enabled", ValueSpec::Bool),
        (
            "modes",
            ValueSpec::List {
                item: &ValueSpec::Choice(&["left", "right"]),
                max_items: 2,
            },
        ),
    ]);
    let record = |modes: &[&str]| {
        Value::Record(
            [
                (
                    "modes".into(),
                    Value::List(modes.iter().map(|s| Value::Choice((*s).into())).collect()),
                ),
                ("enabled".into(), Value::Bool(false)),
            ]
            .into(),
        )
    };
    assert_eq!(spec.validate(&record(&["left", "right"])), Ok(()));
    for value in [
        record(&["other"]),
        record(&["left", "right", "left"]),
        Value::Bool(false),
    ] {
        assert_eq!(
            spec.validate(&value),
            Err(CapabilityError::ConstraintViolation)
        );
    }
    let Value::Record(mut fields) = record(&[]) else {
        unreachable!()
    };
    fields.remove("enabled");
    fields.insert("extra".into(), Value::Bool(false));
    assert_eq!(
        spec.validate(&Value::Record(fields)),
        Err(CapabilityError::ConstraintViolation)
    );
    let invalid = ValueSpec::List {
        item: &ValueSpec::Integer {
            unit: Unit::Count,
            min: 9,
            max: 1,
            step: 1,
        },
        max_items: 2,
    };
    assert_eq!(
        invalid.validate(&Value::List(vec![])),
        Err(CapabilityError::InvalidDescriptor)
    );
}
