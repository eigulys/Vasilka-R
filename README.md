# Vasilka 0.2.0

„Vasilka“ yra „Rust“ kalba sukurta darbalaukio programa semplams rasti, klausyti, žymėti ir redaguoti. „Windows 11 x64“ paketas veikia be interneto ir „Python“. Pirmas bibliotekos skenavimas naudoja komplekte esantį CLAP modelį. „openSUSE“ dar neišbandyta.

**[Atsisiųsti „Windows x64“ ZIP](https://github.com/eigulys/Vasilka-R/releases/download/v0.2.0/vasilka-v0.2.0-windows-x64.zip)** · [Paleidimas ir atnaujinimas](docs/START.md) · [Leidimo pastabos](CHANGELOG.md)

Išskleisk visą ZIP į rašomą aplanką ir paleisk `Vasilka.cmd` arba `vasilka-desktop.exe`. Pirmą kartą atnaujindamas išsaugok ankstesnio `data` aplanko kopiją. Katalogas ir talpyklos kuriami vietoje. Semplai lieka savo aplankuose.

[Patikros](STATUS.md) · [Projekto sprendimai](KLAUSIMAI.md) · [Specifikacija](SPECS.md) · [Darbai](TOLIAU.md) · [Perdavimas](HANDOFF.md) · [Komponentai ir licencijos](docs/THIRD-PARTY.md)

## Darbalaukio programa

GUI išdėstymą ir dizainą aptark pagal [GUI zonų schemą ir vardų žodyną](docs/GUI-ZONOS.md).

```powershell
cargo build --workspace --release --locked
target/release/vasilka-desktop.exe --catalog target/darbalaukio.sqlite
```

„Libraries“ indeksuoja vietinius aplankus. „Explore“ leidžia naršyti, klausyti ir redaguoti semplus prieš įtraukiant juos į katalogą. „File → Import Python catalog“ perkelia duomenis iš Python SQLite katalogo į tuščią Rust katalogą. Žymos įtraukiamos kairiuoju pelės mygtuku ir atmetamos dešiniuoju. Paieška atitinka bent vieną kiekvienos aktyvios žymų grupės narį. „Match all tags“ reikalauja visų įtrauktų žymų. Sinonimų grupes galima keisti arba importuoti JSON formatu per „Preferences → Search synonyms“.

„Sample List“ varnelės žymi grupę, kurią galima įtraukti į projektą, kopijuoti ar vilkti. Stulpeliai rikiuojami paspaudus antraštę, o antraščių kontekstiniame meniu pasirenkami matomi stulpeliai. „Random“ renkasi iš visų filtrą atitinkančių semplų. „Similar“ režime didesnį panašumo balą gavę semplai pasirenkami dažniau.

„Similar“ etaloną perkelia į aktyvaus sąrašo viršų ir po juo išrikiuoja kandidatus. „Aspects“ ir „Similarity“ pateikia grafines juostas, o išsamus pasirinkto rezultato palyginimas rodomas šalia bangos. „Clear filters“ atstato paiešką ir užbaigia „Similar“. Kairiosios juostos „Expand view“ piktograma parodo pilnus rodinių pavadinimus.

Sąrašo stulpeliai automatiškai užpildo turimą plotį. Juos galima keisti tempiant antraštės kraštą, o antraštės kontekstiniame meniu pasirinkus „Reset column widths“ atkurti proporcijas. Po paieškos lauku spustelėk filtrą, kurį nori nuimti. Kai atvertas „Libraries“, laikydamas „Shift“ spustelėk „Tags“. Abi skydelio dalys gauna po pusę aukščio. Spustelėjus vieną iš aktyvių piktogramų, ta dalis uždaroma.

„Edit tags“ veikia semplų sąraše ir katalogo semplo bangos kontekstiniame meniu. Pasirink „Character / timbre“ arba „Sample type“ naujoms žymoms. Programa išsaugo įvestą raidžių dydį. Esamų žymų kategorijos nesikeičia. „File → Export user tags…“ išsaugo vartotojo žymų pavadinimus, grupes ir failų vardų atitikmenis JSON faile. „File → Import user tags…“ kitame kompiuteryje prideda naujas žymas ir praleidžia jau esamas. Semplų keliai ir individualūs priskyrimai neperkeliami. Žymos skydelyje rodomos, kai yra priskirtos bent vienam aktyvios bibliotekos semplui.

„Preferences → Library scanning → Audio analysis threads“ pasirink, kiek gijų skirti garso analizei per kitą skenavimą. Galima rinktis nuo vienos iki visų programai prieinamų loginių procesorių skaičiaus. Pavyzdžiui, turint 8 galima skirti 6. „Auto“ palieka du loginius procesorius kitam darbui, kai jų pakanka, ir pasirenka nuo vienos iki keturių gijų. Failų patikrai naudojamos iki dviejų gijų. CLAP analizė vykdoma atskirai su dviem ONNX gijomis.

### Garso atpažinimas

„Preferences → Recognition“ rodo modelio aplanką, jo failų dydį ir patikros būseną. Programa fone tikrina failus, paruošia žymų etalonus ir atlieka bandomąjį skaičiavimą. Tuo metu galima naršyti ir klausytis. Pirmas skenavimas katalogą naršymui pateikia prieš CLAP klasifikavimą.

- „Test on selected sample“ parodo priimtas žymas, „Analyze library“ klasifikuoja jau įtrauktus semplus.
- „CLAP model folder…“ pakeičia modelį po sėkmingos patikros. „Use bundled model“ grąžina komplekto modelį. „Disable CLAP“ ir „Enable CLAP“ išsaugo pasirinkimą kataloge.
- „Download CLAP model“ arba „Repair“ atkuria trūkstamus ar pažeistus komplekto failus. Sutikrinama užfiksuotos versijos SHA-256 ir išbandomas modelis. Nutrūkus ryšiui paspausk dar kartą. Kol modelis nepasiekiamas, veikia DSP ir žymos pagal failų vardus.
- „ONNX Runtime…“ skirta patikimai išorinei bibliotekai. Keičiant jau įkeltą biblioteką reikia iš naujo paleisti programą.

„Preferences → Recognition → Trim quiet edges and normalize for CLAP“ yra pasirenkamas „robust-v1“ režimas. Jis praverčia, kai semplai turi ilgus tylius kraštus arba skiriasi jų garsumas. Prieš atpažinimą programa garso kopijoje patrumpina tylią pradžią ir pabaigą, iš abiejų pusių palieka po 20 ms ir normalizuoja pikinį lygį. Failai ir perklausa nesikeičia. Parinktis aktyvi pasirinkus vietinį CLAP modelio aplanką.

### Naršymas ir redagavimas

Dešiniosios juostos rodyklė perjungia įrankių piktogramas ir pavadinimus. Pavadinimus galima peržiūrėti dar nepasirinkus semplo. Pasirinkęs semplą spustelėk įrankį, kad atvertum jo nustatymus. Antras to paties įrankio paspaudimas juos užveria.

Pirmą kartą atvėrus senesnį katalogą, programa fone patikrina FL Studio projektus. Eigą rodo būsenos juosta. Pakeitus projektus, pakartotinai skenuok biblioteką arba naudok CLI komandą `refresh-fl-projects`. Pagal projekto ir susietų takelių pavadinimus parenkamos žodyne esančios žymos. Ciklams pirmiausia taikomas rankinis BPM, tada projekto tempas. Kai keli projektai vienodai tikėtini, programa gali pasirinkti vieną jų tempų pagal ritmą ir trukmę. Jei duomenų nepakanka, BPM lieka tuščias. „Show FL project info“ rodo projekto tempą ir vienkartiniams garsams.

„Reset manual assignments“ atstato automatinį BPM, MIDI natą, klasę bei anksčiau atmestas automatines žymas. „Favorites“ dvigubas paspaudimas paleidžia perklausą. Parinktis „Reveal in library on click“ leidžia vienu paspaudimu atverti semplą jo bibliotekoje. „Libraries → More → Use inherited colors for older subfolders“ įjungia paveldėjimą anksčiau nuspalvintiems poaplankiams.

„Tags → New tag“ iškart priskiria naują žymą semplams, kurių failo varde yra jos pavadinimas. Pažymėk žymą ir spausk redagavimo piktogramą „Filename aliases“. Įrašyk trumpinius arba frazes, atskirtus kableliais, pavyzdžiui, `big thump, low punch` prie „Kicks“. Pakeitimai iškart taikomi esamam katalogui ir naujiems failams. `BD`, `SD` ir `CLP` jau priklauso „Kicks“, „Snares“ ir „Claps“. Semplo kontekstinio meniu „Edit tags“ leidžia pridėti ir pašalinti žymas. Skyrikliai yra kablelis ir kabliataškis. Tarpai lieka žymos dalimi, pavyzdžiui, `beat box`. FL Studio projektų aplankų semplai automatiškai gauna „FLS“ žymą. Jų kontekstinio meniu „Show FL project info“ atveria projekto duomenis.

FX įrankiai atveriami dešinėje nuo „Sample View“. „Preview“ perklauso apdorotą semplą ir „Sample View“ parodo jo bangą arba spektrogramą. Sustabdžius garsą mygtuku „Stop“, „Stop preview“ ar tarpo klavišu, apdorotas vaizdas lieka. „Original“ grąžina darbinį garsą ir vaizdą išsaugant FX nustatymus. Pakeitęs efektą dar kartą spausk „Preview“. „Quick save“ (`Ctrl+S`) išsaugo ir indeksuoja numeruotą WAV, o „Save As…“ leidžia pasirinkti kelią. „Drag sample“ paruošia visą apdorotą WAV vilkimo metu ir panaudoja peržiūros renderį, jei nustatymai sutampa. Laikant `Alt`, galima vilkti pažymėtą apdoroto garso atkarpą. „Reset all edits“ FX juostos gale grąžina aktyvaus šaltinio garsą ir išvalo neišsaugotus pakeitimus. Jei šaltinis viršija vieno darbinio buferio 256 MiB PCM ribą, pažymėk trumpesnę atkarpą ir rinkis „Edit selected range“.

„Noise reduction“ skiltyje pažymėk triukšmo atkarpą bangos formoje ir dešiniuoju pelės mygtuku rinkis „Use selection as noise profile“. „Loop & fades“ persidengimą pritaiko pakeitus „Overlap“. Sandūros grafike pelės ratukas keičia mastelį. „Envelopes“ skiltyje rombas keičia kreivės išlinkį. „Ghost envelopes“ kartu rodo kitas nubrėžtas kreives. Efekto „Free envelope · Dry/Wet“ priskiria jam „Free“ kreivę. Apačia reiškia sausą signalą, viršus reiškia visą efekto signalą.

„Clear playback start“ išvalo bangos pradžios žymeklį bei atranką. „Shift+Space“ įjungia ciklą einamajai perklausai. „Play“ rodo ∞, kol perklausa cikliška. Įjungus „Playback → Chromatic keyboard“, Z–M ir Q–U klavišų eilėmis galima groti semplą arba jo atranką. Z groja originaliu tonu, Q pakelia viena oktava. Atleidus klavišą garsas sustabdomas. „File → Batch tools“ atlieka kirpimą ir normalizavimą atskirais WAV failais ir palieka JSON ataskaitą. „Trim silence“ išsaugo pažymėto ciklo garsą ir perkelia ciklo bei cue žymas pagal nukirptos pradžios ilgį.

Po netikėto uždarymo „File → Recover working draft“ atkuria paskutinę įrašytą darbinę kopiją, atranką ir renderinimo parametrus. Juodraščio kontrolinis taškas laikomas šalia katalogo. Išsaugojus arba atstačius pakeitimus, programa pašalina juodraščio kontrolinį tašką. Uždarant programą, pakeitimus galima vėliau atkurti per „Recover working draft“.

„View“ leidžia atskirai rodyti ar slėpti „Sample View“ ir „Sample List“. „Preferences → Taskbar settings“ valdo atkūrimo, lygio, bangos formos, tinklelio, semplo savybių ir eksporto juostas. „Waveform“, „Spectrum“ ir „Dual“ naudoja tą pačią semplo laiko ašį.

„Projects“ saugo virtualią aplankų hierarchiją ir semplų nuorodas. „Import“ skaito Python ir Rust `project.json` v1/v2. „Export“ sukuria perkeliamą failų rinkinį. „Project options“ valdo Grid, diskretizavimo dažnį, kanalus, formatą ir lygio apdorojimą. Aplankų parinktys gali paveldėti arba pakeisti atskirus nustatymus.

Darbalaukis ir CLI gali naudoti tą patį vietiniame diske laikomą Rust katalogą. Praleidus `--catalog`, pirmiausia tikrinamas `VASILKA_RUST_HOME`, tada `portable.ini`. Kūrimo aplinkos numatytoji vieta yra `.local/catalog-rust.sqlite`. `sample-atlas` paleidžia tą patį CLI. `search` grąžina JSON, o `--text` įjungia teksto eilutes. `search --similar FAILAS` rikiuoja rezultatus pagal panašumą.

### Paketo kūrimas

Naudok „PowerShell 7“, MSVC su x64 CRT, [modelio manifeste](crates/vasilka-catalog/src/clap-assets.json) nurodytus failus, išskleistą ONNX wheel ir [FFmpeg 9.1 kompiliavimo instrukciją](docs/THIRD-PARTY.md). Prieš pakavimą nusistatyk kelių kintamuosius. Aplanke su FFmpeg vykdomaisiais failais turi būti originalios licencijos.

```powershell
cargo build --workspace --release --locked
./scripts/package-windows.ps1 -Model $model -OnnxRuntime $dll -FfmpegDirectory $ffmpeg -Output target/vasilka-v0.2.0-windows-x64.zip
```

Linux aplinkoje po `cargo build --workspace --release --locked` paleisk `sh scripts/package-linux.sh`. Paketui reikia tos sistemos garso ir grafinės aplinkos bibliotekų. Darbalaukio vilkimas į kitas programas tikrinamas pirmiausia „Windows“ aplinkoje.

### Trečio etapo patikros

```powershell
cargo test --workspace --offline --locked
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
$env:VASILKA_STAGE3_BENCH_CATALOG = (Resolve-Path target/stage3-bench/catalog-30000.sqlite).Path
cargo test --release --locked -p vasilka-desktop browse_performance -- --ignored --nocapture
```

Našumo testas naudoja jau indeksuotą bandomąjį katalogą ir skaičiuoja laiką iki pirmos rezultatų eilutės, užklausų, darbalaukio kadrų bei „Similar“ svorių p95. Bandymo būsena aprašyta [STATUS.md](STATUS.md).

## Bibliotekos ir analizė

```powershell
cargo build --release --locked
target/release/vasilka.exe --catalog target/pavyzdys.sqlite index 'User/Sample'
target/release/vasilka.exe --catalog target/pavyzdys.sqlite search 'bassline -demo' --json
target/release/vasilka.exe --catalog target/pavyzdys.sqlite catalog-check
target/release/vasilka.exe --catalog target/pavyzdys.sqlite peaks 1 --level 2 --bins 64
target/release/vasilka.exe --catalog target/pavyzdys.sqlite similar --id 1 --weights 50,50,50,50,50
```

Kūrimo aplinkos numatytoji Rust duomenų bazė yra `.local/catalog-rust.sqlite`. Kelią galima pakeisti su `--catalog` arba `VASILKA_RUST_HOME`. SQLite failą ir jo bangos formų talpyklą laikyk vietiniame diske. Bibliotekas galima indeksuoti iš pasirinkto šaltinio katalogo. `index --force` leidžia perskaičiuoti analizę, `--preferred` suteikia pirmenybę pasirinktam failui, o `Ctrl+C` leidžia tęsti darbus per kitą `index`. Neatsakančios failų sistemos laukimo ribą valdo `--io-timeout`. Šaltinio failai atveriami skaityti.

`search` supranta kabutes, `-žodis`, vieno simbolio šabloną `?`, sinonimus, bibliotekos ir aplanko sritį, žymas, klasę bei skaitinius intervalus. `--after-id` leidžia skaityti kitą puslapį nurodžius paskutinį ankstesnio puslapio ID. `tag ID` rodo žymų kilmę, o `tag ID add|reject|clear ŽYMA` keičia rankinį priskyrimą. `asset-user` keičia žvaigždutę, slėpimą, klasę, BPM bei MIDI natą. `exclusion ROOT PREFIX [--restore]` keičia vienos bibliotekos išimtį. `similar` lygina suderinamų versijų rezultatus ir praneša, kiek kandidatų trūksta arba turi kitą analizės versiją. `--start-frame` ir `--end-frame` parenka šaltinio intervalą.

Kai `similar` praneša apie nebaigtus ar nesuderinamus rezultatus, paleisk atitinkamos bibliotekos `index`. Su `--force` gali perskaičiuoti jau esamus Rust rezultatus.

`peaks` grąžina kiekvieno šaltinio kanalo minimumus ir maksimumus. Nulinio lygio binas apima iki 256 šaltinio kadrų, kiekvienas aukštesnis lygis sujungia keturis binus. Failui viršijus 90 s, piramidė tebeapima visą šaltinį, o DSP vertinimui naudojama iki 90 s.

### Python v4 katalogo importas

```powershell
target/release/vasilka.exe --catalog target/importuotas.sqlite import-python 'D:/Documents/ChatGPT/sample manager/Vasilka/.local/catalog.sqlite' --dry-run
target/release/vasilka.exe --catalog target/importuotas.sqlite import-python 'D:/Documents/ChatGPT/sample manager/Vasilka/.local/catalog.sqlite'
```

`--dry-run` pateikia ataskaitą ir nesukuria tikslinio failo. Importas skaito vieną SQLite momentinę kopiją su patvirtintomis WAL operacijomis. Prireikus kelią galima aiškiai perkelti su kartojamu `--remap 'D:/senas=E:/naujas'`. `catalog-check` patikrina importuotos duomenų bazės vientisumą. Atskirame Rust kataloge išlieka projektų, versijų ir rankinių duomenų sąsajos. Vietines bangos formas ir Rust deskriptorius galima generuoti `index` komanda.

### Kodekai ir vietinis CLAP

„Symphonia“ dekoduoja PCM WAV, AIFF, FLAC, „Vorbis“ ir kitus įjungtus formatus. Pakete yra vietinis FFmpeg garso dekoderis. Už paketo ribų galima naudoti `ffmpeg` ir `ffprobe` iš `PATH` arba pateikti jų kelius `VASILKA_FFMPEG` ir `VASILKA_FFPROBE` kintamuosiuose. Garso srautas lieka šaltinio diskretizavimo dažnio ir kanalų skaičiaus. [FFmpeg paketai](https://ffmpeg.org/download.html)

Pakete `vasilka.exe clap-check` automatiškai randa modelį. `vasilka.exe clap-repair` atkuria komplekto failus. `clap-check [--model APLANKAS] [--runtime BIBLIOTEKA] [FAILAS]` patikrina pasirinktą vietinį modelį ir pasirinktinai išveda failo vektorių bei žymų balus. `classify [--model APLANKAS] [--runtime BIBLIOTEKA] [--library ID]` įrašo modelio rezultatus į katalogą ir pakartotinai naudoja to paties šaltinio bei modelio rezultatus. `ORT_DYLIB_PATH` gali nurodyti biblioteką vietoje `--runtime`. Modelio aplanke turi būti `onnx/audio_model.onnx`, `onnx/text_model.onnx`, `config.json`, `preprocessor_config.json`, `tokenizer.json` ir `tokenizer_config.json`. Klasifikavimas naudoja CPU ir gali veikti su jau indeksuota biblioteka.

### Antro etapo patikros

- [`stage2_fixture.py`](scripts/stage2_fixture.py) generuoja 30 000 ir 100 000 failų bibliotekas nuosekliai naudojant `--count 30000`, tada `--start 30000 --count 100000` tame pačiame bandomajame aplanke.
- [`stage2_recovery.py`](scripts/stage2_recovery.py) stebi pradėtus darbus, nutraukia bandomąjį indeksavimo procesą, jį paleidžia iš naujo ir laikinai pakeičia vieno bandomojo aplanko NTFS skaitymo teises.
- [`stage2_codecs.py`](scripts/stage2_codecs.py) sukuria kodekų matricą. Nustačius `VASILKA_CODEC_FIXTURES` į jos aplanką, paleisk `cargo test --locked -p vasilka-media --test codecs -- --ignored`.
- [`stage2_clap_parity.py`](scripts/stage2_clap_parity.py) iš tos pačios konfigūracijos gautus rezultatus palygina naudojant Python atskaitos aplinką.
- [`stage2_audio_gate.py`](scripts/stage2_audio_gate.py) paleidžia WASAPI patikrą su nuolatiniu indeksavimo ir panašumo užklausų krūviu. Prieš bandymą paruošk `target/stage1-reference.wav`, `target/stage1-reference.flac` ir `target/stage1-clock.wav`. `--checks-only --seconds 65` palieka trumpą srauto patikrą ir prideda perjungimų, delsos, įrenginio atkūrimo bei laikrodžio bandymus.

## Garso diagnostika

Projekto šakniniame aplanke su stabiliu Rust paleisk:

```powershell
cargo run --locked -- audio-check
cargo run --locked -- probe "User/Sample/bassline 2.wav"
cargo run --locked -- simulate "User/Sample/bassline 2.wav" --output-rate 48000 --mode stream
cargo run --locked -- simulate "User/Sample/bassline 2.wav" --output-rate 48000 --mode ram
cargo run --locked -- play "User/Sample/bassline 2.wav" --rate 48000 --mode stream --mute
cargo run --locked -- play "User/Sample/bassline 2.wav" --rate 48000 --mode ram --mute
cargo test --workspace --locked
```

- `audio-check` išvardija garso įrenginius ir numatytuosius formatus.
- `probe` nuskaito WAV arba FLAC šaltinio metaduomenis.
- `simulate` atkartoja skirtingo dydžio garso išvesties užklausas ir išveda PCM kontrolinę sumą. Imituojama išvestis veikia tiek greitai, kiek leidžia kompiuteris.
- `play` atveria natyvią garso išvestį. `--mute` garso įrenginiui perduoda tylą ir leidžia matuoti PCM tiekimą bei išvesties iškvietimus. Garsinį bandymą galima paleisti su `--gain-db -24` be `--mute`. Įrenginį galima pasirinkti pagal `audio-check` parodytą ID su `--device`.
- Abu atkūrimo būdai priima `--start-frame` ir `--end-frame`. Pradžia įtraukiama, pabaiga yra pirmas nebegrojamas šaltinio kadras. `stream` dekoduoja dalimis. Diagnostinis `ram` prieš grojimą paruošia PCM, iki 32 MiB vienam bandymui.

## WASAPI grįžtamojo signalo palyginimas

```powershell
cargo run --locked -- play "User/Sample/bassline 2.wav" --rate 48000 --gain-db -24 --compare-modes
```

Komanda vieną kartą groja iš disko, vieną iš RAM ir tiesiogiai palygina tos pačios WASAPI išvesties įrašus. Ji išveda sutapdinimo, kadrų poslinkių ir įvesties `xrun` rodiklius. Reikalingas įrenginio numatytasis stereo F32 formatas ir žinomos trukmės intervalas iki 32 MiB PCM. `--mute` leidžia tyliai patikrinti abu atkūrimo kelius. `--loopback` atskirai palygina vieno bandymo signalą su iš failo paruošta PCM atskaita.

WASAPI fiksuoja pasirinktos išvesties Windows garso miksą. Vasilka matavimo PCM laiko RAM ir išveda tik matavimo rodiklius. [WASAPI grįžtamasis signalas](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording)

## Nuolatinė garso sesija

```powershell
cargo run --release --locked -- transport-check "User/Sample/bassline 2.wav" --seconds 15 --mute
cargo run --release --locked -- transport-check "User/Sample/bassline 2.wav" --seconds 1 --switches 1000 --mute
cargo run --release --locked -- transport-check "User/Sample/bassline 2.wav" --seconds 1 --reopen --mute
```

Sesija naudoja du iš anksto skirtus PCM lizdus, dekodavimo giją ir trumpų PCM intervalų talpyklą. `transport-check` persuka pasirinktą intervalą tame pačiame įrenginio sraute. `--alternate` leidžia bandymo viduryje pereiti į kitą failą, o su `--switches` kaitalioja failus ir pradžios kadrus. `--loopback` lygina pasikartojančius WASAPI grįžtamojo signalo ciklus. `--loopback-buffer-frames` nustato matavimo įvesties buferį. `--load` įjungia foninį failo skaitymą ir CPU apkrovą.

## Pirmojo etapo matavimai

Bandymo signalų generatoriui reikia „Python“ ir `soundfile`. Pasirink naują tikslinį aplanką, nes generatorius saugo jau esančius failus.

```powershell
python scripts/stage1_fixture.py target/stage1-fixtures
cargo run --release --locked -- play "target/stage1-fixtures/stage1-clock.wav" --rate 48000 --gain-db -24 --loopback --playhead-marker-frame 4800
cargo run --release --locked -- transport-check "target/stage1-fixtures/stage1-reference.wav" --alternate "target/stage1-fixtures/stage1-reference.flac" --seconds 3600 --start-frame 44100 --end-frame 661500 --gain-db -30 --loopback --process-loopback --loopback-buffer-frames 24000 --load --no-cache
```

Laikrodžio bandymas lygina suplanuotą žymos laiką su jos pradžia WASAPI grįžtamajame signale. Valandos bandymo viduryje nuolatinė sesija pereina iš PCM24 WAV į FLAC. Su `--process-loopback` atskirai palyginamas Vasilka proceso signalas ir pasirinktos WASAPI išvesties bendras miksas. Jeigu proceso signalas sutampa, o bendrame mikse yra pavienių nepaaiškintų bangos formos skirtumų, bendro mikso išvada pateikiama kaip `inconclusive`. Mikso kadrų poslinkiai ir `xrun` žymos lieka bandymo klaidomis. [Windows proceso garso fiksavimas](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/) Laikrodžio matavimo metu pasirinktoje išvestyje turi skambėti tik bandomoji žyma.

## Garso sąvokos

- **Šaltinio kadras** apima visų šaltinio kanalų reikšmes vienu laiko momentu.
- **Įrenginio kadras** žymi vieną išvesties laiko poziciją, įskaitant tylą. **Suplanuotas intervalas** susieja išvesties kadrus su šaltinio pozicijomis ir išlaiko trupmeninę konvertavimo fazę.
- **Atkūrimo karta** žymi atkūrimo užklausą, o **įrenginio epocha** žymi garso srauto sesiją. Įrašai turi abu identifikatorius.
- **Eilės ištuštėjimas** fiksuojamas, kai išvesčiai prireikia PCM iki pabaigos žymos ir eilė tuščia. Tyla po pabaigos žymos skaičiuojama atskirai.

`vasilka-core` aprašo kadrus ir jų atitikmenis, `vasilka-media` dekoduoja bei keičia diskretizavimo dažnį, `vasilka-engine` perduoda PCM per fiksuotos talpos SPSC eilę, o `vasilka-cli` vykdo diagnostiką. Ilgalaikių matavimų eiga ir pirmojo etapo priėmimo būsena fiksuojama [STATUS.md](STATUS.md).
