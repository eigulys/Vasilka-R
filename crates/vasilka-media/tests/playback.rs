use std::{
    fs::{self, File},
    io::Write,
    num::NonZeroU32,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use vasilka_media::{PcmSource, PlaybackSource};

struct Fixture(PathBuf);

impl Fixture {
    fn impulse() -> Self {
        const FRAMES: u32 = 1201;
        const SAMPLE_RATE: u32 = 44_100;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("vasilka-{}-{nonce}.wav", std::process::id()));
        let mut file = File::create_new(&path).unwrap();
        let fixture = Self(path);
        let data_bytes = FRAMES * 2;
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        file.write_all(&16_u32.to_le_bytes()).unwrap();
        file.write_all(&1_u16.to_le_bytes()).unwrap(); // PCM
        file.write_all(&1_u16.to_le_bytes()).unwrap(); // Mono
        file.write_all(&SAMPLE_RATE.to_le_bytes()).unwrap();
        file.write_all(&(SAMPLE_RATE * 2).to_le_bytes()).unwrap();
        file.write_all(&2_u16.to_le_bytes()).unwrap();
        file.write_all(&16_u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&data_bytes.to_le_bytes()).unwrap();
        for index in 0..FRAMES {
            let value: i16 = if index == 735 { 16_384 } else { 0 };
            file.write_all(&value.to_le_bytes()).unwrap();
        }
        fixture
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn resamples_exact_range_and_compensates_fft_delay() {
    let file = Fixture::impulse();
    let source = PcmSource::open(&file.0).unwrap();
    let mut playback =
        PlaybackSource::new(source, 147, Some(1201), NonZeroU32::new(48_000).unwrap()).unwrap();
    let mut frames = Vec::new();
    let mut block = [[0.0; 2]; 73];
    loop {
        let count = playback.read(&mut block).unwrap();
        if count == 0 {
            break;
        }
        frames.extend_from_slice(&block[..count]);
    }
    assert_eq!(frames.len(), (1054_u64 * 48_000).div_ceil(44_100) as usize);
    assert!(frames.iter().all(|[left, right]| left == right));
    let (index, loudest) = frames
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a[0].abs().total_cmp(&b[0].abs()))
        .unwrap();
    assert_eq!(index, 640);
    assert!(loudest[0] > 0.4);
}

#[test]
fn loading_a_range_seeks_and_remaps_embedded_loop_and_labels() {
    let location = tempfile::tempdir().unwrap();
    let path = location.path().join("range.wav");
    let source = vasilka_media::Clip {
        data: (0..3000)
            .map(|frame| (frame as f32 * 0.04).sin() * 0.5)
            .collect(),
        rate: 44100,
        channels: 1,
        markers: vasilka_media::WaveMarkers {
            forward_loop: Some((1500, 2400)),
            unity_midi: Some(45),
            cues: vec![vasilka_media::Cue {
                id: 5,
                frame: 1600,
                label: Some("Inside".into()),
            }],
        },
    };
    source
        .write_wav(
            &mut std::fs::File::create(&path).unwrap(),
            vasilka_media::Encoding::Float32,
        )
        .unwrap();
    let region = vasilka_media::Clip::load_range(&path, 1300..2500).unwrap();
    assert_eq!(&region.data, &source.data[1300..2500]);
    assert_eq!(region.markers.forward_loop, Some((200, 1100)));
    assert_eq!(region.markers.cues[0].frame, 300);
    assert_eq!(region.markers.unity_midi, Some(45));
    assert!(vasilka_media::Clip::load_range(&path, 2990..3200).is_err());
}

#[test]
fn every_chromatic_key_resamples_and_restarts_the_selection() {
    let file = Fixture::impulse();
    for device in [44100.0, 48000.0] {
        for note in 0..24 {
            let rate = (device / 2.0_f64.powf(f64::from(note) / 12.0)).round() as u32;
            let source = PcmSource::open(&file.0).unwrap();
            let mut reader =
                PlaybackSource::new(source, 147, Some(1201), NonZeroU32::new(rate).unwrap())
                    .unwrap();
            for _ in 0..2 {
                let mut out = vec![[0.0; 2]; 1400];
                let count = reader.read(&mut out).unwrap();
                assert_eq!(count, (1054_u64 * u64::from(rate)).div_ceil(44100) as usize);
                let peak = out
                    .iter()
                    .enumerate()
                    .max_by(|(_, a), (_, b)| a[0].abs().total_cmp(&b[0].abs()))
                    .unwrap();
                assert!(
                    peak.1[0].abs() > 0.05
                        && (peak.0 as f64 - 588.0 * f64::from(rate) / 44100.0).abs() < 2.0,
                    "note {note}, {peak:?}"
                );
                reader.restart(147, 1201).unwrap();
            }
        }
    }
}
