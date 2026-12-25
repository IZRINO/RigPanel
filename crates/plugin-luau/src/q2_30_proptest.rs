use proptest::prelude::*;
use rigpanel_plugin_api::{CapabilityError, EqBand};

const SCALE: i64 = 1 << 30;

fn sample_rate_strategy() -> impl Strategy<Value = (u16, u32)> {
    prop_oneof![
        (20u16..=20_000, 8_000u32..=768_000),
        (20u16..=20_000).prop_flat_map(|freq| {
            let nyquist = 2 * u32::from(freq);
            (Just(freq), (nyquist + 1)..=(nyquist + 32))
        }),
        (20u16..=20_000, 1_000_000u32..=16_000_000),
    ]
}

fn assert_jury_stable(coeffs: [i32; 5]) {
    let a1 = i64::from(coeffs[3]);
    let a2 = i64::from(coeffs[4]);
    assert!(
        SCALE - a1 - a2 > 0,
        "Jury failure (SCALE - a1 - a2 <= 0): {coeffs:?}"
    );
    assert!(
        SCALE + a1 - a2 > 0,
        "Jury failure (SCALE + a1 - a2 <= 0): {coeffs:?}"
    );
    assert!(SCALE + a2 > 0, "Jury failure (SCALE + a2 <= 0): {coeffs:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn q2_30_valid_bands_are_jury_stable_or_rejected_safely(
        (frequency_hz, sample_rate_hz) in sample_rate_strategy(),
        gain_cdb in -1200i16..=1200,
        q_centi in 20u16..=1200,
    ) {
        let band = EqBand {
            frequency_hz,
            gain_cdb,
            q_centi,
        };
        let first = band.peaking_biquad_q2_30(sample_rate_hz);
        let second = band.peaking_biquad_q2_30(sample_rate_hz);
        prop_assert_eq!(first, second);

        match first {
            Ok(coeffs) => {
                prop_assert!(sample_rate_hz > 2 * u32::from(frequency_hz));
                assert_jury_stable(coeffs);
            }
            Err(err) => {
                prop_assert!(matches!(
                    err,
                    CapabilityError::ConstraintViolation | CapabilityError::UnsafeWrite
                ));
            }
        }
    }

    #[test]
    fn q2_30_arbitrary_and_extreme_inputs_never_panic_and_reject_invalid(
        frequency_hz in any::<u16>(),
        gain_cdb in any::<i16>(),
        q_centi in any::<u16>(),
        sample_rate_hz in prop_oneof![
            any::<u32>(),
            prop_oneof![Just(0u32), Just(1u32), Just(40u32), Just(48_000u32), Just(u32::MAX)],
        ],
    ) {
        let band = EqBand {
            frequency_hz,
            gain_cdb,
            q_centi,
        };
        let result = band.peaking_biquad_q2_30(sample_rate_hz);
        let in_domain = (20..=20_000).contains(&frequency_hz)
            && (-1200..=1200).contains(&gain_cdb)
            && (20..=1200).contains(&q_centi)
            && sample_rate_hz > 2 * u32::from(frequency_hz);

        if !in_domain {
            prop_assert_eq!(result, Err(CapabilityError::ConstraintViolation));
        } else {
            match result {
                Ok(coeffs) => assert_jury_stable(coeffs),
                Err(err) => prop_assert_eq!(err, CapabilityError::UnsafeWrite),
            }
        }
    }
}
