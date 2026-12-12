# Vasilka · sesijos perdavimas

Atnaujinta 2026-12-12. Saugykla [eigulys/Vasilka-R](https://github.com/eigulys/Vasilka-R), šaka `main`, leidimas [v0.2.0](https://github.com/eigulys/Vasilka-R/releases/tag/v0.2.0). [Pakeitimai](CHANGELOG.md) · [Paleidimas ir duomenys](docs/START.md) · [Patikros](STATUS.md) · [Kiti darbai](TOLIAU.md)

Kodas įrašytas [2a86400](https://github.com/eigulys/Vasilka-R/commit/2a86400b07fc66315be92731c9dfb235be647c21). [„Windows“ patikra](https://github.com/eigulys/Vasilka-R/actions/runs/48979298101) sėkmingai patikrino įkeltą ZIP. Prie leidimo pateikti `SHA256SUMS.txt` ir atitinkamas FFmpeg 9.1 šaltinio archyvas. Praėjo visi 98 testai, įskaitant keturis papildomus.

## Kas svarbu tęsiant

- „Windows 11 x64“ ZIP yra pagrindinis produktas. Perkeliant išsaugoti visą `data` aplanką. Senas `.local/catalog-rust.sqlite` ir „Python“ katalogas lieka atskiri. 12-oji migracija paslepia tuščius WAV. Katalogo bandymams naudoti kopiją.
- [CLAP failų manifestas](crates/vasilka-catalog/src/clap-assets.json) nustato tikslią „Xenova“ versiją ir ONNX DLL. [Atkūrimas](crates/vasilka-catalog/src/bundle.rs) vykdomas tik paprašius, naudoja sisteminius „Windows“ curl ir tar. Daliniai failai paliekami `models/.repair-<revizija>`. Modelį ir licencijas atnaujinti kartu. [Platinimo pagrindas](docs/THIRD-PARTY.md)
- [Darbalaukio patikra](crates/vasilka-desktop/src/recognition.rs) veikia atskiroje gijoje. Darbo srities `recognition_disabled` išsaugo išjungimą. Kai modelio kelias nenurodytas, pakete jis randamas pagal vykdomąjį failą. Senas tuščias kelias neskyrė nepasirinkto modelio nuo išvalyto. Pakeitus jau įkeltą ONNX biblioteką, reikia paleisti iš naujo.
- [Indeksavimas](crates/vasilka-desktop/src/catalog.rs) atveria naršymą prieš CLAP darbą. [FL ryšių atnaujinimas](crates/vasilka-catalog/src/scan.rs) išsaugo rankinius nustatymus. Ankstesnėje 6 369 įrašų FL imtyje visiems priskirta „FLS“, 4 975 turėjo projekto BPM, 448 gavo papildomų žodyno žymų. Nesant patikimo tempo, likusių 1 394 įrašų BPM nespėjamas.
- Aptariant sąsajos pakeitimus naudoti [GUI zonas](docs/GUI-ZONOS.md). „Stop preview“ sustabdo garsą ir palieka efektų vaizdą, „Original“ atkuria darbinę bangą.

## Patikros tvarka

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo build --workspace --release --locked --offline
cargo test -p vasilka-desktop --release --locked --offline --no-run
```

[Pakavimo instrukcijos](README.md#paketo-kūrimas). Išskleisk ZIP į naują rašomą aplanką. Paleisk `vasilka.exe doctor`, `vasilka.exe clap-check` ir abu darbalaukio paleidiklius iš kito darbinio aplanko. Tikrinant atkūrimą naudoti atskirą kopiją. Nurodžius `VASILKA_TEST_MODEL` į išorinį modelį ir nukopijavus ką tik sukompiliuotą testų EXE šalia programos, vykdyti `verify.exe portable_first_scan switch_custom_then_restore_bundle --ignored --test-threads=1`. Išbandyti kodekus ir didelio katalogo naršymą pagal README.

Šios sesijos vietiniai žurnalai bei ZIP yra `target/v020/`. Ankstesnė paleista programa palikta veikti, jos failas išsaugotas kaip `target/release/vasilka-desktop-before-v020.exe`. Kūrimo aplanke esantys EXE neturi komplekto išteklių. Naudotojo patikrai rinktis išskleistą ZIP. Originalūs darbų, klausimų, būsenos bei perdavimo užrašai vietoje išsaugoti kaip `target/v020/initial-*.md`.
