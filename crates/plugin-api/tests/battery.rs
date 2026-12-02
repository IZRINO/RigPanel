use rigpanel_plugin_api::{BATTERY_STATUS, BatteryReading, CapabilityError, Value};

#[test]
fn battery_reading_requires_an_exact_percentage_and_charging_flag() {
    let reading = BatteryReading::new(18, true).unwrap();
    let value = Value::from(reading);
    assert_eq!(BatteryReading::try_from(&value), Ok(reading));
    assert_eq!(reading.percent(), 18);
    assert!(reading.charging());
    assert_eq!(BATTERY_STATUS.validate(&value), Ok(()));

    let Value::Record(mut fields) = value else {
        panic!("battery reading is a record");
    };
    for invalid in [Value::Integer(101), Value::Integer(-1), Value::Bool(true)] {
        fields.insert("percent".into(), invalid);
        let value = Value::Record(fields.clone());
        assert_eq!(
            BatteryReading::try_from(&value),
            Err(CapabilityError::ConstraintViolation)
        );
        assert!(BATTERY_STATUS.validate(&value).is_err());
    }
    fields.insert("percent".into(), Value::Integer(0));
    fields.insert("charging".into(), Value::Integer(1));
    assert!(BatteryReading::try_from(&Value::Record(fields)).is_err());
}
