# Vasilka sesijos perdavimas

Atnaujinta 2026-12-08. Darbo šaka yra `main`, susieta su „GitHub“ saugykla [eigulys/Vasilka-R](https://github.com/eigulys/Vasilka-R).

## A varianto darbalaukis

- **A1 / C1.** Bendrieji meniu ir perklausos valdikliai yra vienoje eilėje, atskirti vertikaliomis linijomis. „Clear playback start“ išvalo bangos pradžios žymeklį bei atranką. „Shift+Space“ įjungia ciklą tik einamajai perklausai. „Play“ rodo ∞, kol perklausa cikliška arba įjungta nuolatinė „Loop“ nuostata.
- **B1.** Navigacijos juosta pagal numatymą suskleista. „Expand view“ parodo pavadinimus. Juostos būsena išsaugoma kartu su darbo sritimi. Lango ir antraštės logotipas yra originalus Python `vasilka.png`. Valdiklių atlasui naudotos to paties projekto `editor_icons.py` piktogramos. [Ištekliai](crates/vasilka-desktop/assets) · [Piktogramų įkėlimas](crates/vasilka-desktop/src/icons.rs)
- **D1–D4.** Vienas virtualizuotas sąrašas rodo etaloną pirmoje eilutėje ir rikiuoja kandidatus žemiau. Įprasti stulpeliai ir eilučių veiksmai pasiekiami abiem režimais. Panašumas vaizduojamas juostomis, pasirinkto rezultato grafikai yra prie bangos, o `Adjust ranking` atveria svorius. „Clear filters“ atstato katalogo filtrus ir atšaukia aktyvią „Similar“ užklausą. [Darbalaukio valdikliai](crates/vasilka-desktop/src/app.rs) · [Panašumo užklausa](crates/vasilka-desktop/src/similar.rs)
- Šio pakeitimo regresijos patikros naudoja sintetinius WAV. `similar_uses_catalog_rows_and_clear_filters_restores_browsing` tikrina etaloną, eilučių rikiavimą, laikiną ciklą ir filtrų atstatymą. `clearing_playback_start_uses_frame_zero_and_keeps_the_view` tikrina atkūrimą nuo pradžios ir priartinimo išsaugojimą.
- Panašumo darbuotojas pakartotinai naudoja su aktyviais filtrais susietus katalogo duomenis. Pakeitus svorius, perrikiuojamas ID ir aspektų reikšmių sąrašas. Keičiant išdėstymą ar stulpelius, kandidatų analizės dar kartą paleisti nereikia.
- „Windows“ patikroje praėjo 54 darbo srities testai. Atskirame optimizuotos versijos bandyme su 30 000 sintetinių semplų paieškos p95 buvo 12,88 ms, darbalaukio kadro p95 0,78 ms, o „Similar“ persirikiavimo p95 9,42 ms. Ilgo WASAPI įrenginio bandymo šiam pakeitimui nekartojome.

## Trečio etapo darbalaukis

- Prieš keičiant GUI išdėstymą, vartotojo minimus zonų kodus sutikrink su [GUI zonų schema ir vardų žodynu](docs/GUI-ZONOS.md). Perkeltoms zonoms palik jų kodus.

- [Programos langas](crates/vasilka-desktop/src/app.rs) sujungia virtualizuotą sąrašą, bibliotekas, „Explore“, žymas, favoritus, „Similar“ ir atkuriamą darbo sritį.
- [Redaktorius](crates/vasilka-desktop/src/editor.rs) perduoda darbinį PCM, spektrogramą, efektus ir WAV renderinimą foninei gijai. Ilgo failo atrankai `Clip::load_range` persuka iki atrankos ir dekoduoja tik darbinę atkarpą. [Versijų saugykla](crates/vasilka-catalog/src/versions.rs) atkuria pertrauktą publikavimą pagal įrašytą failo kontrolinę sumą.
- [Projektų saugykla](crates/vasilka-catalog/src/projects.rs) palaiko Python `project.json` v1/v2, eksportą, Grid ir hierarchijos tikrinimą. [Įrašymas](crates/vasilka-desktop/src/recording.rs) naudoja bendrą CPAL įvestį su CLI. [Windows OLE integracija](crates/vasilka-desktop/src/native_drag.rs) pateikia šaltinio ar paruošto WAV kelius.
- [Paleidimas ir pakavimas](README.md#darbalaukio-programa) · [Priėmimo būsena](STATUS.md#3-etapo-darbalaukio-patikros--2026-12-07) · [Priėmimo kriterijai](SPECS.md#step-3--rebuild-the-complete-egui-desktop-application)

## Antro etapo atskaita

- `vasilka-catalog` turi penkias SQLite migracijas, paieškos projekciją, atnaujinamus indeksavimo darbus, visos trukmės VPK bangos formas, DSP, žymas ir vietinį CLAP. Penkta migracija atskiria importuotas senas, atsitiktines ir rankines aplankų spalvas. `vasilka-media` palaiko tikslų persukimą įjungtuose kodekuose ir pasirinktinį FFmpeg dekoderį. [CLI komandos](README.md#bibliotekos-ir-analizė) · [Bandymų rezultatai](STATUS.md#2-etapas--katalogas-ir-garso-analizė--2026-12-07)
- Python atskaita yra `D:\Documents\ChatGPT\sample manager\Vasilka` ties `e462c4f`. Jos `.local/catalog.sqlite` skaityk tik importo režimu. Nuosekli patikros kopija yra `target/stage2-python-v4-snapshot.sqlite`, patikrintas importas yra `target/stage2-legacy-final.sqlite`. Rust numatytoji DB yra `.local/catalog-rust.sqlite`. Bandomosios DB, modelio ir garso matavimų artefaktai yra atskiruose `target/` aplankuose.
- Įprastas testinis garso failas yra `User/Sample/bassline 2.wav`. „Windows 11“ ir „Realtek“ WASAPI yra pirminė tikrinimo aplinka. „openSUSE“ numatytas vėlesniam bandymui. Atvirų produkto klausimų ir testų leidimo ieškok [KLAUSIMAI.md](KLAUSIMAI.md).
- Python atskaitos saugykla yra atskira. Bandomieji garso failai ir ekrano nuotraukos yra vietiniame `User/` aplanke. Katalogai ir sugeneruoti paketai laikomi `.local/` bei `target/`.

## Greita patikra naujoje sesijoje

```powershell
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --release --locked
target/release/vasilka.exe audio-check
target/release/vasilka.exe --catalog target/stage3-smoke/catalog.sqlite catalog-check
target/release/vasilka-desktop.exe --catalog target/stage3-smoke/catalog.sqlite
```

Jei MSVC susiejimo įrankis negali sukurti laikino failo smėliadėžėje, šiai komandų sesijai nustatyk `TEMP` ir `TMP` į rašomą `target\msvc-temp` aplanką.
