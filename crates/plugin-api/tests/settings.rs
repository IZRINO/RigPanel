use rigpanel_plugin_api::{CapabilityError, EqBand, EqCurve, Setting, ValueSpec};

#[test]
fn a_curve_preserves_hundredths_and_combines_peak_gain_with_preamp() {
    let mut curve = EqCurve {
        bands: [EqBand {
            frequency_hz: 1000,
            gain_cdb: 0,
            q_centi: 100,
        }; 10],
        preamp_db: -3,
    };
    curve.bands[0].gain_cdb = 625;
    let setting = Setting::Peq(curve.clone());
    assert!(ValueSpec::Peq.validate(&setting.to_value()).is_ok());
    assert!((curve.response_db(1000., 96_000) - 3.25).abs() < 1e-9);
    curve.bands[9].q_centi = 19;
    assert!(
        ValueSpec::Peq
            .validate(&Setting::Peq(curve).to_value())
            .is_err()
    );
}

#[test]
fn q2_30_preflight_matches_the_device_encoding_boundary() {
    let mut band = EqBand {
        frequency_hz: 6335,
        gain_cdb: 1200,
        q_centi: 20,
    };
    assert!(band.peaking_biquad_q2_30(96_000).is_ok());
    band.frequency_hz += 1;
    assert_eq!(
        band.peaking_biquad_q2_30(96_000),
        Err(CapabilityError::UnsafeWrite)
    );
    assert_eq!(
        band.peaking_biquad_q2_30(8000),
        Err(CapabilityError::ConstraintViolation)
    );
}

#[test]
fn q2_30_preflight_rejects_a_pole_quantized_onto_the_unit_circle() {
    let band = EqBand {
        frequency_hz: 20,
        gain_cdb: 0,
        q_centi: 1200,
    };
    assert!(band.peaking_biquad_q2_30(96_000).is_ok());
    // A synthetic high sample rate makes this flat filter's quantized
    // feedback words sum to exactly 2^30 without overflowing either word.
    assert_eq!(
        band.peaking_biquad_q2_30(8_000_000),
        Err(CapabilityError::UnsafeWrite)
    );
}
