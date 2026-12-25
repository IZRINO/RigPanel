use criterion::{Criterion, criterion_group, criterion_main};
use rigpanel_plugin_api::{EqBand, EqCurve};
use std::hint::black_box;

const SAMPLE_RATE_HZ: u32 = 48_000;
const POINT_COUNT: usize = 406;

fn sample_curve() -> EqCurve {
    EqCurve {
        preamp_db: -3,
        bands: [
            EqBand {
                frequency_hz: 32,
                gain_cdb: 350,
                q_centi: 80,
            },
            EqBand {
                frequency_hz: 64,
                gain_cdb: 200,
                q_centi: 110,
            },
            EqBand {
                frequency_hz: 125,
                gain_cdb: -150,
                q_centi: 140,
            },
            EqBand {
                frequency_hz: 250,
                gain_cdb: -275,
                q_centi: 180,
            },
            EqBand {
                frequency_hz: 500,
                gain_cdb: 125,
                q_centi: 200,
            },
            EqBand {
                frequency_hz: 1_000,
                gain_cdb: 250,
                q_centi: 150,
            },
            EqBand {
                frequency_hz: 2_000,
                gain_cdb: -325,
                q_centi: 240,
            },
            EqBand {
                frequency_hz: 4_000,
                gain_cdb: 400,
                q_centi: 120,
            },
            EqBand {
                frequency_hz: 8_000,
                gain_cdb: 175,
                q_centi: 90,
            },
            EqBand {
                frequency_hz: 16_000,
                gain_cdb: -200,
                q_centi: 70,
            },
        ],
    }
}

fn log_frequencies() -> Vec<f64> {
    (0..POINT_COUNT)
        .map(|i| 20.0 * (20_000.0 / 20.0_f64).powf(i as f64 / (POINT_COUNT - 1) as f64))
        .collect()
}

fn bench_eq_curve(c: &mut Criterion) {
    let curve = sample_curve();
    let frequencies = log_frequencies();
    let mut out = vec![0.0_f64; frequencies.len()];
    let prepared = curve.prepare(SAMPLE_RATE_HZ);

    let mut group = c.benchmark_group("eq_curve_406x10");
    group.bench_function("baseline_response_db", |b| {
        b.iter(|| {
            for (&freq, slot) in frequencies.iter().zip(out.iter_mut()) {
                *slot = curve.response_db(black_box(freq), black_box(SAMPLE_RATE_HZ));
            }
            black_box(&out);
        });
    });
    group.bench_function("prepared_batch", |b| {
        b.iter(|| {
            prepared.response_db_batch(black_box(&frequencies), black_box(&mut out));
            black_box(&out);
        });
    });
    group.bench_function("prepare_and_batch", |b| {
        b.iter(|| {
            let p = black_box(&curve).prepare(black_box(SAMPLE_RATE_HZ));
            p.response_db_batch(black_box(&frequencies), black_box(&mut out));
            black_box(&out);
        });
    });
    group.finish();
}

criterion_group!(benches, bench_eq_curve);
criterion_main!(benches);
