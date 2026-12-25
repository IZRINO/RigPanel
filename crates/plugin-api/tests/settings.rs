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

#[test]
fn prepared_eq_curve_matches_baseline_response_within_one_micro_db() {
    let curves = [
        EqCurve {
            preamp_db: -3,
            bands: [
                EqBand {
                    frequency_hz: 31,
                    gain_cdb: 1200,
                    q_centi: 20,
                },
                EqBand {
                    frequency_hz: 62,
                    gain_cdb: -950,
                    q_centi: 141,
                },
                EqBand {
                    frequency_hz: 125,
                    gain_cdb: 625,
                    q_centi: 70,
                },
                EqBand {
                    frequency_hz: 250,
                    gain_cdb: -375,
                    q_centi: 200,
                },
                EqBand {
                    frequency_hz: 500,
                    gain_cdb: 1200,
                    q_centi: 1200,
                },
                EqBand {
                    frequency_hz: 1000,
                    gain_cdb: -1200,
                    q_centi: 1200,
                },
                EqBand {
                    frequency_hz: 2000,
                    gain_cdb: 450,
                    q_centi: 350,
                },
                EqBand {
                    frequency_hz: 4000,
                    gain_cdb: -600,
                    q_centi: 85,
                },
                EqBand {
                    frequency_hz: 8000,
                    gain_cdb: 875,
                    q_centi: 420,
                },
                EqBand {
                    frequency_hz: 16000,
                    gain_cdb: -1150,
                    q_centi: 20,
                },
            ],
        },
        EqCurve {
            preamp_db: 8,
            bands: [EqBand {
                frequency_hz: 1893,
                gain_cdb: 1200,
                q_centi: 1200,
            }; 10],
        },
        EqCurve {
            preamp_db: -12,
            bands: [EqBand {
                frequency_hz: 20,
                gain_cdb: -1200,
                q_centi: 1200,
            }; 10],
        },
    ];
    let freqs: Vec<f64> = (0..406)
        .map(|i| 20.0 * (20_000.0 / 20.0_f64).powf(f64::from(i) / 405.0))
        .collect();
    let mut batch = vec![0.0_f64; freqs.len()];
    let mut max_err = 0.0_f64;

    for sample_rate_hz in [44_100_u32, 48_000, 96_000, 192_000] {
        for curve in &curves {
            assert!(curve.validate().is_ok());
            let prepared = curve.prepare(sample_rate_hz);
            assert_eq!(prepared.sample_rate_hz(), sample_rate_hz);
            prepared.response_db_batch(&freqs, &mut batch);
            for (&freq, &got) in freqs.iter().zip(&batch) {
                let expected = curve.response_db(freq, sample_rate_hz);
                let err = (got - expected).abs();
                assert!(
                    err < 1e-6,
                    "rate={sample_rate_hz} freq={freq}: got={got} expected={expected} err={err}"
                );
                max_err = max_err.max(err);
            }
        }
    }
    assert!(max_err < 1e-6);
}
