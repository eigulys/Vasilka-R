const ENVELOPE_RATE: f64 = 100.0;
const MIN_CONFIDENCE: f64 = 0.40;

pub(crate) fn estimate(samples: &[f32], rate: u32) -> (Option<f64>, Option<f64>) {
    let hop = rate as usize / ENVELOPE_RATE as usize;
    if samples.len() < 250 * hop {
        return (None, None);
    }

    // Measure positive energy changes in broad frequency bands every 10 ms.
    // A logarithmic scale lets quieter beats support the tempo of louder beats.
    let (mut low, mut mid) = (0.0, 0.0);
    let energies: Vec<[f64; 3]> = samples
        .chunks_exact(hop)
        .map(|block| {
            let mut bands = [0.0; 3];
            for &sample in block {
                let sample = f64::from(sample);
                low += 0.045 * (sample - low);
                mid += 0.35 * (sample - mid);
                for (sum, band) in bands.iter_mut().zip([low, mid - low, sample - mid]) {
                    *sum += band * band;
                }
            }
            bands.map(|band| (band / hop as f64).sqrt())
        })
        .collect();
    let mut peaks = [0.0_f64; 3];
    for frame in &energies {
        for (peak, &level) in peaks.iter_mut().zip(frame) {
            *peak = peak.max(level);
        }
    }
    let mut onset: Vec<_> = energies
        .windows(2)
        .map(|frames| {
            (0..3)
                .filter(|&band| peaks[band] >= 1e-5)
                .map(|band| {
                    let floor = peaks[band] * 0.08;
                    ((frames[1][band] + floor) / (frames[0][band] + floor))
                        .ln()
                        .clamp(0.0, 1.0)
                })
                .sum::<f64>()
        })
        .collect();
    let mean = onset.iter().sum::<f64>() / onset.len() as f64;
    for value in &mut onset {
        *value = (*value - mean - 0.045).max(0.0);
    }
    if onset.iter().filter(|&&value| value > 0.15).count() < 4 {
        return (None, Some(0.0));
    }

    let max_lag = (onset.len() / 2).min(241);
    let correlations: Vec<_> = (0..=max_lag)
        .map(|lag| {
            let (mut aa, mut bb, mut ab) = (0.0, 0.0, 0.0);
            for (&a, &b) in onset.iter().zip(&onset[lag..]) {
                aa += a * a;
                bb += b * b;
                ab += a * b;
            }
            ab / (aa * bb).sqrt().max(1e-12)
        })
        .collect();
    let max_period = 120.min(max_lag - 1);
    let winner = (24..=max_period)
        .filter_map(|lag| {
            let [left, center, right] = correlations[lag - 1..=lag + 1].try_into().ok()?;
            if center < MIN_CONFIDENCE || center < left || center <= right {
                return None;
            }
            let fine = (0.5 * (right - left) / (2.0 * center - left - right)).clamp(-0.5, 0.5);
            let period = lag as f64 + fine;
            let bpm = 60.0 * ENVELOPE_RATE / period;
            let repeat = (2 * lag - 2..=2 * lag + 2)
                .filter_map(|i| correlations.get(i).copied())
                .reduce(f64::max)
                .unwrap_or(center);
            let confidence = 0.7 * center + 0.3 * repeat;
            // A mild metrical preference resolves half/double-tempo ties.
            let penalty = (bpm / 120.0).log2().abs() * 0.075;
            (confidence >= MIN_CONFIDENCE).then_some((confidence - penalty, confidence, bpm))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0));
    winner.map_or((None, Some(0.0)), |(_, confidence, bpm)| {
        (Some(bpm), Some(confidence))
    })
}

pub(crate) fn bar_fit(seconds: f64, bpm: f64) -> Option<f64> {
    let bars = seconds * bpm / 240.0;
    let count = bars.round();
    if !(1.0..=32.0).contains(&count) {
        return None;
    }
    let error = (bars - count).abs();
    (error < (count * 0.02).min(0.05)).then_some(error / count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_the_beat_with_syncopation_and_abstains_for_isolated_hits() {
        let render = |events: &[f64]| {
            (0..160_000)
                .map(|frame| {
                    let time = f64::from(frame) / 16000.0;
                    events
                        .iter()
                        .find_map(|&event| {
                            let age = time - event;
                            (0.0..0.08).contains(&age).then(|| {
                                ((age * 110.0 * std::f64::consts::TAU).sin() * (-90.0 * age).exp())
                                    as f32
                            })
                        })
                        .unwrap_or(0.0)
                })
                .collect::<Vec<_>>()
        };
        let beat = 60.0 / 106.0;
        let events: Vec<_> = (0..4)
            .flat_map(|bar| {
                [0.0, 0.75, 1.0, 2.0, 2.5, 3.0]
                    .map(|beat_in_bar| (f64::from(bar) * 4.0 + beat_in_bar) * beat)
            })
            .collect();
        let result = estimate(&render(&events), 16000);
        assert!(
            result.0.is_some_and(|bpm| (bpm - 106.0).abs() < 1.0),
            "{result:?}"
        );
        assert_eq!(estimate(&render(&[0.17, 1.41, 5.86]), 16000).0, None);
    }
}
