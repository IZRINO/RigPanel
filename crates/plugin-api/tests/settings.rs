use rigpanel_plugin_api::{EqBand, EqCurve, Setting, ValueSpec};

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
