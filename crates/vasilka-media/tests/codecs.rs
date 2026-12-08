use std::{fs, path::Path};

use vasilka_media::PcmSource;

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
