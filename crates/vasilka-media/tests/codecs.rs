use std::{fs, path::Path};

use vasilka_media::PcmSource;

#[test]
fn padded_ieee_float_wav_decodes_and_seeks_without_modifying_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("padded-float.wav");
    let samples = [-0.5_f32, 0.125, 0.75, -0.25];
    let mut wav = b"RIFF".to_vec();
    wav.extend(56_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(20_u32.to_le_bytes());
    wav.extend(b"\x03\0\x01\0");
    wav.extend(44100_u32.to_le_bytes());
    wav.extend(176400_u32.to_le_bytes());
    wav.extend(b"\x04\0\x20\0\0\0\0\0data");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(samples.into_iter().flat_map(f32::to_le_bytes));
    fs::write(&path, &wav).unwrap();
    let mut source = PcmSource::open_native(&path).unwrap();
    assert_eq!(source.info().frames, Some(4));
    let mut decoded = [0.0; 4];
    assert_eq!(source.read_interleaved(&mut decoded).unwrap(), 4);
    assert_eq!(decoded, samples);
    source.seek_stereo(2).unwrap();
    assert_eq!(source.read_interleaved(&mut decoded[..2]).unwrap(), 2);
    assert_eq!(decoded[..2], samples[2..]);
    assert_eq!(fs::read(path).unwrap(), wav);
}

#[test]
#[ignore = "requires locally generated FFmpeg codec fixtures"]
fn codec_matrix_decodes_and_seeks_to_linear_pcm() {
    let variable = std::env::var_os("VASILKA_CODEC_FIXTURES").expect("VASILKA_CODEC_FIXTURES");
    let directory = Path::new(&variable);
    let mut cases = 0;
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        let original = fs::read(&path).unwrap();
        if matches!(name.as_ref(), "empty.wav" | "corrupt.wav") {
            if let Ok(mut source) = PcmSource::open(&path) {
                let mut scratch = vec![0.0; 48000 * source.info().channels.count()];
                assert!(source.read_interleaved(&mut scratch).is_err(), "{name}");
            }
            continue;
        }
        let mut source = PcmSource::open(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        let info = source.info();
        let channels = info.channels.count();
        assert_eq!((info.sample_rate, channels), (48000, 2), "{name}");
        let mut linear = vec![0.0; 48000 * channels];
        let frames = source
            .read_interleaved(&mut linear)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!((14000..=21000).contains(&frames), "{name}: {frames}");
        assert!(
            linear[4000..6000].iter().any(|sample| sample.abs() > 0.05),
            "{name}"
        );
        for start in [0, 401, 4073, frames - 100] {
            source
                .seek_stereo(start as u64)
                .unwrap_or_else(|error| panic!("{name} at {start}: {error}"));
            let mut segment = vec![0.0; 100 * channels];
            assert_eq!(
                source.read_interleaved(&mut segment).unwrap(),
                100,
                "{name}"
            );
            assert_eq!(
                &segment[..],
                &linear[start * channels..(start + 100) * channels],
                "{name} at {start}"
            );
        }
        assert_eq!(fs::read(&path).unwrap(), original, "{name}");
        cases += 1;
    }
    assert_eq!(cases, 22);
}
