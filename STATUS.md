# Vasilka būsena

## „Windows x64“ 0.2.0 · 2026-12-12

ZIP dydis **684 078 844 baitai** (652,39 MiB). Išskleistų 33 failų turinys užima **701 967 565 baitus** (669,45 MiB). Katalogui, bangoms ir klasifikavimo duomenims reikia papildomos vietos. Išskleidus visų failų SHA-256 sutapo su pakavimo aplanko failais.

ZIP SHA-256 `20CC542003B5408ACC673BAC3D7FBF75433142DEE38311CF2274E550FE4063D9`

| Patikra | Rezultatas |
| --- | --- |
| Kompiliavimas | „Rust“ 1.100.1, „Windows x64 MSVC“, užfiksuotos priklausomybės. Praėjo formatavimas, „Clippy“ su `-D warnings`, optimizuotas visos darbo srities kompiliavimas. |
| Regresijos | Praėjo 94 įprasti testai ir 4 atskirai paleisti papildomi testai. Kodekų matricoje 22 tinkami įrašai, tuščias bei sugadintas WAV. |
| Paleidimas | „Windows 11“, nauja kopija, `PATH` tik „System32“. EXE paleistas iš kito darbinio aplanko, po perkėlimo paleistas CMD. Abu langai reagavo, įkėlė komplekto ONNX bei keturias vietines „Visual C++“ bibliotekas. Sukurta nauja 12-osios schemos DB, integralumas „ok“, išorinių raktų klaidų nėra. WMA simuliacija apdorojo 16 384 garso kadrus be trūkių. |
| [Nauja „Windows Server 2025“ virtuali mašina](https://github.com/eigulys/Vasilka-R/actions/runs/48979298101) | „GitHub Actions“ išskleidė iš leidimo atsisiųstą ZIP, sutikrino jo SHA-256 ir patikrino, kad nėra `data`. Programoms užblokuotas išorinis tinklas. „Python“ nepasiekiamas per `PATH`. „vasilka“ ir „sample-atlas“ patikrino tą patį CLAP modelį, pasileido FFmpeg ir ffprobe 9.1. Darbalaukio langai tikrinti vietinėje „Windows 11“ sistemoje. |
| Pirmas skenavimas | Darbalaukio testas pradėjo indeksavimą iškart po katalogo atvėrimo. Gauta viena CLAP analizė. Po pakartotinio paleidimo išliko išjungimas. Išorinio aplanko pasirinkimas ir grįžimas prie komplekto patikrinti su to paties modelio kopijomis. |
| Atsisiuntimas | Tikras siuntimas tęsė 450 000 000 baitų teksto modelio dalį, atsisiuntė kitus failus ir iš archyvo išskleidė tik ONNX DLL. Atskirame bandyme pakeitus vieną `config.json` baitą patikra failą atmetė. Po atkūrimo modelis vėl veikė. |
| Katalogas | 20 441 semplo kopija, 3 bibliotekos, 20 291 parengtas garso įrašas. Vientisumas „ok“, išorinių raktų klaidų nėra. Pirmo bandymo paieškos p95 buvo 522,46 ms vykstant kitoms patikroms. Pakartojus gauta 119,68 ms, kadro p95 0,85 ms ir „Similar“ perrikiavimo p95 9,64 ms. |

### CLAP palyginimas

Šešių modelio failų bendras identifikatorius `c1e46223e6f0d5d79971c5ac5fc49826ce3f870532db9204fd7757caf2429720`. Modelio dydis 621 153 591 baitas. [Manifestas](crates/vasilka-catalog/src/clap-assets.json) · [Šaltiniai](docs/THIRD-PARTY.md)

| Semplas | Priimtos žymos | Palyginimas su 2026-12-07 |
| --- | --- | --- |
| bassline 2.wav | bass | Sutapo. 28 balų didžiausias skirtumas nuo „Python“ 0,000000080, 512 reikšmių vektorių kosinusas viršijo 0,999999. |
| Kick.wav | kicks | Sutapo |
| Snare 22.wav | toms, bongos-congas | Sutapo, bet neatitinka failo pavadinimo. |

Šie bandymai tikrina rezultatų atkuriamumą. Trijų semplų nepakanka įvertinti bendrą klasifikavimo tikslumą. Ilgas WASAPI bandymas šiame leidime nekartotas. Žemiau išsaugoti ankstesni matavimai, keliai į `target/` žymi vietinius istorinius failus.


## 3 etapo darbalaukio patikros · 2026-12-07

Darbalaukyje sujungti „Libraries“, „Explore“, „Favorites“, grupuotos „Tags“, virtualizuotas „Sample List“, „Similar“ ir „Projects“. Darbo sritis atkuria filtrus, stulpelius, bibliotekų plėtrą, paskutinį „Explore“ aplanką, temą, spartųjį valdymą ir garso parinktis. „Sample View“ turi fone skaičiuojamą bangą bei spektrogramą, darbinį PCM, atranką, žymes, kilpą, A/B efektus, makrokomandas ir WAV versijų istoriją. Garsumo, panoramos ir stereo pločio apvalkalai taikomi darbo perklausoje bei renderinant. Prieš WAV iškarpos eksportą atrankos ribos perkeliamos per kirpimą, kilpos persidengimą ir diskretizavimo dažnio konversiją.

| Patikra | Rezultatas |
| --- | --- |
| Projektų katalogas | Automatinės patikros apima saugius vardus, tėvų ir ciklų taisykles, v1/v2 importą, identiškų failų pakartotinį naudojimą, pavadinimų susidūrimus, Grid lizdus ir kelių išėjimą už projekto aplanko. |
| Versijos ir failai | Patikrintas žymių perkėlimas, PCM16/24 ir float32, monotoniškas numeravimas, originalo išlaikymas, publikavimo atkūrimas pagal SHA-256 ir pervardinimas išlaikant projekto nuorodą. |
| Darbinio juodraščio atkūrimas | Testuose atvertas naujas redaktorius ir atkurtas paskutinis darbinis PCM, žymės, atranka, žymeklio vieta bei renderinimo parametrai. Atmetus juodraštį, šaltinio PCM ir failo baitai liko tokie patys. Atkūrimo taškas su vien renderinimo parinktimis išlieka pasikeitus šaltiniui. |
| Darbo sritis | Testuojant nuostatų išsaugojimą atkurtas „Sample List“ matomumas, tinklelio valdiklių matomumas ir „Dual“ rodinys. „View“ leidžia valdyti abu centrinius skydelius, o „Taskbar settings“ valdo septynias valdiklių grupes. |
| Python katalogo nuostatos | Importo regresija tikrina rankines, senas ir atsitiktines aplankų spalvas, grįžtamą paveldėjimo parinktį, rankinių priskyrimų atstatymą ir rankinių žymų pakeitimą. Pradinis Python katalogas išliko nepakeistas. |
| Kodekai ir CLAP | Praėjo atskirai paleista dekodavimo ir persukimo matrica su vietiniu FFmpeg. Vietinis ONNX modelis pateikė „robust-v1“ vektorių ir klasifikacijos balus. |
| Portatyvūs paketai | Patikrintos abiejų Windows ZIP kontrolinės sumos išskleidžiant. Bazinis paketas indeksavo WAV, o `sample-atlas` rado jį tame pačiame portatyviame kataloge. Paketas su vykdymo bibliotekomis dekodavo WMA per FFmpeg ir apdorojo WAV vietiniu ONNX modeliu. Linux pakavimo skriptas praėjo `bash -n`. |
| Windows langas | Ankstesnėje trečio etapo kompiliacijoje atverta stereo banga, per „Realtek“ paleista perklausa, apverstas darbinis PCM ir sąraše parodytas `bassline 2_v001.wav`. FL Studio bandymui naudotojas paruošė 14,404 s eksportą bei 1,667 s atranką. Atrankos PCM sutapo su pilno eksporto intervalu nuo 242 316 kadro. Bandomojo šaltinio ir projekto originalo SHA-256 sutapo. Paketas prieš paskutinius juostų matomumo pakeitimus atvėrė portatyvų katalogą ir parodė 48 kHz „Realtek“ išvestį. Galutinio paketo langas atsirado, o pakartotinę interaktyvią patikrą sustabdė lango įrankio klaida `failed to activate captured window`. Galutinės laidos `egui` darbo srities testai praėjo. |
| „FL Studio 2026“ vilkimas | Naudotojas rankiniu būdu patvirtino visus šešis atvejus. Originalus WAV, redaguotas WAV ir pažymėtos atkarpos WAV priimti ir „Playlist“, ir „Channel Rack“. `IDataObject` regresijos testas papildomai tikrina `CF_HDROP` kelius su Unicode. |
| WASAPI | 1 000 perjungimų su fonine apkrova ir imituota įrenginio klaida persijungė į antrą epochą. PCM eilės ištuštėjimų buvo 0. Realtek įvesties patikroje išsaugotas 48 000 kadrų PCM16 WAV, prarastų kadrų buvo 0. |

[Darbo eigų regresijos](crates/vasilka-catalog/tests/desktop_workflows.rs) · [OLE testas](crates/vasilka-desktop/src/native_drag.rs) · WASAPI perjungimų žurnalas (`target/stage3-acceptance/transport.log`)

Windows ZIP (`target/stage3-final/workbench/Vasilka-Windows-x64.zip`) · Windows ZIP su FFmpeg ir ONNX Runtime (`target/stage3-final/workbench/Vasilka-Windows-x64-with-runtimes.zip`) · Paketų patikros žurnalas (`target/stage3-final/workbench/package-verification.log`)

Rankiniu būdu paruoštų WAV patikra (`target/stage3-latest/manual-wav-verification.log`)

Kadrų matavimas apima `egui` darbą ir foninių užklausų rezultatų priėmimą su 960 bei 1 440 taškų pločiais. Paieškos delsa matuota nuo išsiųstos užklausos iki rezultatų pateikimo. Pirmajame realaus katalogo profilyje kiekviena bibliotekų medžio eilutė peržiūrėdavo 2 194 aplankų spalvų nuostatas. Tėvinių kelių paieška žemėlapyje sumažino darbalaukio kadro p95 nuo 20,37 iki 2,03 ms.

| Katalogas | Pirmi rezultatai | Paieška p95 | Darbalaukio kadras p95 | „Similar“ svorių p95 |
| --- | ---: | ---: | ---: | ---: |
| 31 230 importuotų Python objektų | 154,34 ms | 47,70 ms | 1,76 ms | 22,93 ms |
| 100 000 sintetinių WAV | 56,92 ms | 19,38 ms | 1,21 ms | 58,33 ms |

Realus katalogas (`target/stage3-bench/workbench-real-31230.log`) · 100 000 įrašų apkrova (`target/stage3-bench/workbench-stress-100000.log`)

### Valandos WASAPI bandymas

„Realtek“ išvestis veikė 3 600,053 s ties 48 kHz, perskaičiuodama 44,1 kHz PCM24 WAV ir antroje bandymo pusėje FLAC. PCM eilė ištuštėjo 0 kartų, išvesties iškvietimų terminų praleista 0, iškvietimo trukmės p99 siekė 10 µs. Atskiras Vasilka proceso grįžtamasis signalas sutapo 167 249 langeliuose ir turėjo 0 neatitikimų, 0 poslinkių bei 0 `xrun`. Bendroje WASAPI išvesties fiksacijoje užregistruota 646 nesutapę langai, 2 poslinkiai ir 1 `xrun`, todėl bendros išvesties kriterijus liko neįvykdytas. Nuo vieno darbalaukio apkrovos proceso pabaigos iki kito pradžios praėjo apie 49 s. Vidinė bandymo CPU ir I/O apkrova veikė visą sesiją.

Su galutinės laidos dvejetainiu failu originalaus `bassline 2.wav` perklausos iš disko ir RAM sutapo visuose 677 palygintuose languose be poslinkių. „Playhead“ žymos paklaida siekė 11,631 ms iš leidžiamų 26,667 ms. Per 60 vienkartinių perklausų numatoma pradžios delsa p95 buvo 41,629 ms WAV su talpykla, 41,800 ms WAV be talpyklos ir 41,733 ms FLAC be talpyklos. Atskirame 120 sparčių perjungimų bandyme p95 siekė 63,725 ms.

Valandos WASAPI žurnalas (`target/stage3-acceptance/soak/wasapi-direct.log`) · Pradinis darbalaukio krūvis (`target/stage3-acceptance/soak/desktop-load.log`) · Galutinės laidos krūvis (`target/stage3-acceptance/soak/desktop-load-final-build.log`) · RAM ir disko palyginimas (`target/stage3-acceptance/soak/ram-vs-stream.log`) · Playhead (`target/stage3-acceptance/soak/playhead.log`)

### Pakartotas WASAPI bandymas su originaliu semplu

Pakartotas 3 600,051 s matavimas toje pačioje 48 kHz „Realtek“ išvestyje. Pirmąją pusę naudotas originalus 44,1 kHz PCM24 `bassline 2.wav`, antrąją – FLAC. Visą intervalą kartu vykdyta 100 000 įrašų naršymo ir „Similar“ testų seka. Per matavimą baigti 862 sėkmingi darbalaukio ciklai. WASAPI fiksacijos buferis buvo 48 000 kadrų.

Vasilka proceso signalas sutapo 162 679 languose. PCM eilės ištuštėjimų, praleistų callback terminų, proceso signalo neatitikimų, poslinkių ir `xrun` buvo po 0. Callback trukmės p99 siekė 10 µs. Bendroje WASAPI fiksacijoje poslinkių ir `xrun` buvo po 0, tačiau liko 113 nesutapusių langų. Bendro mikso išvada `inconclusive`. Bandymo binarinio failo ir išleisto paketo virtualios išvesties WAV bei FLAC PCM kontrolinės sumos sutapo.

Galutinė laida papildomai atliko 1 000 perjungimų tarp WAV ir FLAC. Po imituotos įrenginio klaidos perėjo į antrą išvesties epochą. PCM eilės ištuštėjimų ir praleistų callback terminų buvo po 0. Numatoma perjungimo pradžios delsa p95 buvo 63,684 ms.

Pakartotos WASAPI valandos žurnalas (`target/stage3-acceptance/soak/latest-recheck-20261207155737/wasapi.log`) · Nepertraukiama darbalaukio apkrova (`target/stage3-acceptance/soak/latest-recheck-20261207155737/desktop-continuous.log`) · PCM kontrolinės sumos (`target/stage3-final/pcm-comparison.json`) · Galutinės laidos perjungimai (`target/stage3-acceptance/soak/latest-recheck-20261207155737/final-release-switches.log`)

Trečio etapo Windows laida supakuota. „FL Studio“ vilkimo patikra baigta. Bendros WASAPI išvesties išvada ir išsami visų Python bei Rust veiksmų rankinė patikra lieka atviros. „openSUSE“ bandymas atidėtas pagal sutartą Windows prioritetą. Redaktorius krauna iki 256 MiB PCM vienai darbinei kopijai. Ilgesni šaltiniai perklausomi srautiniu būdu, o „Edit selected range“ tiesiogiai dekoduoja pasirinktą atkarpą.

## Garso diagnostika · 2026-12-06

Pirmoji CPAL išvesties patikra atlikta per numatytąją „Garsiakalbiai (Realtek(R) Audio)“ WASAPI išvestį. Naudotas originalus `bassline 2.wav` iš `User/Sample`. Jame yra 635 224 stereo PCM24 kadrai ties 44 100 Hz. Abu bandymai atlikti su 48 000 Hz stereo F32 formatu, numatytuoju WASAPI buferiu ir `--mute`. Naudota Rust derinimo kompiliacija.

| Rodiklis | Srautas iš disko | Paruoštas RAM |
| --- | ---: | ---: |
| PCM kadrų | 691 401 | 691 401 |
| Eilės ištuštėjimo kadrų | 0 | 0 |
| Užfiksuotų išvesties iškvietimų | 1 440 | 1 440 |
| Išvesties blokas, kadrais | 480–1 056 | 480–1 056 |
| Ilgiausias išmatuotas iškvietimas | 185 µs | 127 µs |
| Ilgiausias tarpas tarp iškvietimų | 10,502 ms | 10,443 ms |
| Iškvietimų, kurių trukmė viršijo bloko garso trukmę | 0 | 0 |
| Prarastų diagnostikos įrašų | 0 | 0 |

Trumpai perklausai CPAL taip pat atvėrė 44 100 Hz programos išvesties srautą tame pačiame įrenginyje. WASAPI išvesties tvarkyklės `xrun` skaitiklis neprieinamas. Nutildyto bandymo metu matuotas PCM tiekimas ir callback laikas. Garsinio WASAPI grįžtamojo signalo matavimo rezultatai pateikti toliau. [CPAL diagnostikos dokumentacija](https://github.com/RustAudio/cpal/blob/master/UPGRADING.md#4-buffer-overunderrun-reported-via-callbackinfoxrun-not-errorkindxrun) · [Bandymo klausimas](KLAUSIMAI.md)

Imituota išvestis ties 48 kHz pateikė 691 401 kadrą su ta pačia kontroline suma `eca865f60658a148` trimis atvejais: WAV srautu, iš paruošto RAM ir srautu iš tame pačiame kompiuteryje sukurtos FLAC kopijos. 410 šaltinio kadrų FLAC intervalas po konvertavimo pateikė 447 išvesties kadrus.

Praėjo keturi automatiniai testai. Jie tikrina PCM ir laiko žymas keičiant užklausos dydį, atminties operacijas renderinimo metu, eilės ištuštėjimą, telemetrijos perpildymą, trupmeninę šaltinio poziciją ir konvertavimo delsos kompensavimą. Praėjo `cargo fmt --all -- --check` ir `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`. [Atkūrimo komandos](README.md#garso-diagnostika)


## Garsinis WASAPI bandymas · 2026-12-06

Sutarti du `bassline 2.wav` bandymai atlikti per tą pačią „Realtek“ WASAPI išvestį. Abiem atvejais naudotas 48 kHz stereo F32 bendro režimo formatas, numatytasis buferis ir −24 dB programinis stiprinimas. Grįžtamasis signalas laikytas atmintyje tik iki matavimo pabaigos.

| Rodiklis | Srautas iš disko | Paruoštas RAM |
| --- | ---: | ---: |
| PCM kadrų išvestyje | 691 401 | 691 401 |
| Išvesties eilės ištuštėjimo kadrų | 0 | 0 |
| Iškvietimų, kurių trukmė viršijo bloko garso trukmę | 0 | 0 |
| Ilgiausias išmatuotas išvesties iškvietimas | 530 µs | 1 047 µs |
| Užfiksuotų grįžtamojo signalo kadrų | 693 120 | 693 120 |
| Grįžtamojo signalo eilėje prarastų kadrų | 0 | 0 |
| WASAPI įvesties `xrun` žymų | 2 | 1 |
| WASAPI įvesties `xrun` pozicijos įraše | 0 ir 78 720 | 0 |
| Pradinio sutapdinimo koreliacija su tiesiogine PCM atskaita | 0,902132 | 0,902132 |

Abiejuose įrašuose WASAPI pateikė po įvesties `xrun` žymą ties pirmu užfiksuotu bloku. Disko bandyme antra žyma užfiksuota ties 1,64 s grįžtamojo signalo laiko ašyje. Ji pati savaime nepatvirtina trūkio išvestyje. Tiesioginio PCM palyginimo koreliacija nepasiekė 0,9999 sutapimo slenksčio, todėl iš šių dviejų įrašų spręsti apie girdimo strigimo priežastį negalima. [WASAPI grįžtamasis signalas](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording)

Pridėta `play --compare-modes` komanda. Ji abiem variantams naudoja tą patį įrenginio ID ir RAM palygina du per tą patį Windows garso įrenginį užfiksuotus signalus. Naujos komandos įrenginių kelias patikrintas dviem nutildytais 4 800 kadrų bandymais. Palyginimo algoritmas patikrintas su dirbtiniais kanalų maišymo, praleistų kadrų ir sugadintos pradžios atvejais. Praėjo visi aštuoni automatiniai testai ir `clippy`. [Paleidimo komanda](README.md#wasapi-grįžtamojo-signalo-palyginimas)


## Nuolatinė WASAPI sesija · 2026-12-06

Q5 bandyme vyko tiesioginis disko ir RAM WASAPI įrašų palyginimas. Sutapo visi 675 aktyvūs langai, poslinkių neaptikta. Abiem atvejais pateikta po 691 401 PCM kadrą, o išvesties eilė neištuštėjo. WASAPI matavimo įvestis pateikė po pradinę `xrun` žymą ir vieną papildomą žymą RAM bandyme ties 45 120 įrašo kadru.

Įgyvendinti du daugkartiniai PCM lizdai, atskira WAV ir FLAC dekodavimo gija, tiksli kadrų paieška, kartos perjungimas su rampomis, pristabdymas, garso stiprinimas, talpykla ir ribotos talpos įrašymo eilė. To paties pasirinkto WAV ir FLAC intervalo 640 000 kadrų kontrolinė suma yra `f22ac15fe2ac4090`.

„Realtek“ WASAPI sesija atliko 1 000 perjungimų ir persukimų bei atkūrė 1 001 kartą per 40,284 s. PCM eilė neištuštėjo, o nė vienas callback neviršijo bloko garso trukmės. Callback p99 buvo 17 µs. Pagal CPAL laiko žymas apskaičiuota mišrių perjungimų pradžios delsa p95 buvo 73,712 ms. Dvi nuoseklios įrenginio sesijos sėkmingai atvertos tame pačiame įrenginyje.

Pirmuose 72 ir 75 s WAV ir FLAC bandymuose su fonine apkrova išvesties PCM eilė neištuštėjo, o callback terminai nebuvo viršyti. 75 s bandyme grįžtamasis signalas turėjo 36 nesutapusius langus iš 2 074 ir 4 WASAPI įvesties `xrun` žymas. Patikra tęsiama su CPAL realaus laiko prioritetu ir didesniu grįžtamojo signalo įvesties buferiu. Iki galutinio priėmimo reikia 60 min srauto įrodymų ir likusių fizinio įrenginio bei delsos patikrų.


64 s bandyme įjungus CPAL realaus laiko prioritetą ir 3 840 kadrų WASAPI matavimo buferį sutapo 1 561 grįžtamojo signalo langas. Nebuvo užfiksuota poslinkių, įvesties `xrun` žymų, išvesties eilės ištuštėjimų ar per ilgų callback iškvietimų. Pirmas sintetinio signalo 60 min bandymas atmestas dėl PCM eilės ištuštėjimų apkrovos metu. Vėlesnei sesijai dekodavimo gijai suteiktas garso prioritetas, padidintas PCM rezervas ir sutrumpintas nebeaktyvaus lizdo atlaisvinimas.

Patikrintas 48 000 kadrų stereofoninis įrašymas iš WASAPI įvesties, WAV PCM16 galutinė antraštė ir atominis paskelbimas į naują kelią. Suprogramuotos įrenginio klaidos bandyme įrenginys iš naujo sėkmingai atvertas antroje epochoje. Pakartotinio 60 min bandymo žurnalas rašomas į `target/stage1-soak-v2.log`.

Antrasis 60 min bandymas sustabdytas užfiksavus WASAPI matavimo įvesties `xrun` žymą ir šešis nesutapusius langus devintą minutę. Iki tol išvestis veikė be PCM eilės ištuštėjimų ir callback terminų viršijimų.


Penkių WASAPI žymos bandymų paklaidos buvo +275, −50, +659, +367 ir +365 µs. Didžiausia absoliuti paklaida 0,659 ms, o pagal išmatuotą 480 kadrų periodą ir 60 Hz sąsajos kadrą apskaičiuota riba 26,667 ms. Matavimas atliktas skaitmeniniame WASAPI grįžtamajame signale.

| Vienkartinės perklausos iš ramybės būsenos, po 60 pradžių | Pagal įrenginio laiką apskaičiuota p95 pradžia | Callback p99 | PCM eilės ištuštėjimo kadrai |
| --- | ---: | ---: | ---: |
| WAV, įkaitinta PCM talpykla | 41,649 ms | 19 µs | 0 |
| WAV, išjungta PCM talpykla | 41,822 ms | 8 µs | 0 |
| FLAC, išjungta PCM talpykla | 41,614 ms | 11 µs | 0 |

Bandymai be Vasilka PCM talpyklos buvo atlikti vietiniame diske su įkaitinta OS failų talpykla. Atskiros patikros per SMB šiame kompiuteryje dar neatliktos. Po laikrodžio ir delsos matavimų paleistas valandos bandymas su 24 000 kadrų WASAPI matavimo buferiu. Žurnalas rašomas į `target/stage1-soak-v3.log`.

### 60 min sinchronizavimo rezultatas

Nuolatinė „Realtek“ sesija veikė 3 600,160 s. Pirmąją pusę srautiniu būdu skaitė 44,1 kHz PCM24 WASAPI bandymo signalą ir konvertavo į 48 kHz. Po vieno perjungimo antrąją pusę tuo pačiu režimu skaitė FLAC. Visą laiką veikė atskira failo skaitymo ir CPU apkrovos gija.

- Įrenginiui pateikti 172 800 576 PCM kadrai. Išvesties eilės ištuštėjimų, prarastų diagnostikos įrašų ir callback termino viršijimų buvo 0. Callback p99 buvo 18 µs.
- WASAPI matavimo įvesties `xrun` žymų ir nustatytų PCM pozicijos poslinkių buvo 0. Sutapo 167 247 grįžtamojo signalo langai. Vienas 1 024 kadrų langas nesutapo iki 20-os minutės ir vėliau nesutapimų nebuvo.
- **Griežta valandos grįžtamojo signalo patikra nepriimta.** Dabartinis WASAPI įrašas apima bendrą sistemos miksą. Iš vieno lango negalima nustatyti, ar pasikeitė Vasilka signalas, ar įrašą paveikė kitas šaltinis.

Visas bandymo žurnalas (`target/stage1-soak-v3.log`)


### Atskirai matuojamas Vasilka procesas

Pridėtas `--process-loopback` režimas. Jis vienu metu stebi Vasilka proceso garsą ir fizinės WASAPI išvesties miksą. 64,158 s bandomojoje sesijoje sutapo visi 1 498 proceso ir 1 499 išvesties mikso aktyvūs langai. Abiejose matavimo šakose poslinkių, nesutapimų ir `xrun` žymų buvo 0. Po šios patikros paleistas 60 min bandymas su abiem šakomis. Bandomosios sesijos žurnalas (`target/stage1-process-pilot-v5.log`) · Valandos bandymo žurnalas (`target/stage1-soak-v5.log`)


## 1 etapo „Windows 11“ priėmimas · 2026-12-07

**„Windows 11“ garso variklio patikros baigtos.** Nuolatinė „Realtek“ WASAPI sesija veikė 3 600,156 s su fonine I/O ir CPU apkrova. Pirmąją pusę dekodavo stereo 24 bitų PCM WAV, antrąją pusę dekodavo FLAC. Abiem atvejais 44,1 kHz šaltinis konvertuotas į 48 kHz. Perduoti visi 172 800 576 PCM kadrai. Išvesties eilės ištuštėjimų, callback termino viršijimų ir prarastų diagnostikos įrašų buvo 0. Callback p99 buvo 19 µs. Valandos žurnalas (`target/stage1-soak-v5.log`)

Vasilka proceso WASAPI signale sutapo visi 167 248 patikrinti langai. Nesutapimų, kadrų poslinkių ir `xrun` žymų buvo 0. Bendrame „Windows“ mikse sutapo 167 246 langai, trys liko nepaaiškinti. Bendro mikso išvada `inconclusive`. Bendro mikso kadrų poslinkių ir `xrun` žymų nebuvo. Valandos bandymo vykdomasis failas dar naudojo vieną griežtą išėjimo kodą, todėl dėl bendro mikso skirtumų grąžino klaidą. Naujausioje CLI abi išvados pateikiamos atskirai.

Kontroliuojamas bandymas su atskiru garsą grojančiu procesu sukėlė keturis bendro mikso nesutapimus. Vasilka proceso signale sutapo visi 842 langai. Dabartinė CLI priėmė Vasilka proceso signalą ir išlaikė `inconclusive` bendro mikso išvadą. Kontrolinio bandymo žurnalas (`target/stage1-mix-control.log`)

Galutinėje kompiliacijoje per 1 000 persukimų bei perjungimų sėkmingai pradėta 1 001 atkūrimo karta. Išvesties eilės ištuštėjimų ir callback terminų viršijimų buvo 0. Praėjo visi 16 automatiniai testai, `clippy` ir `release` kompiliacija. Signalų generatorius patikrintas sukuriant WAV, FLAC ir laikrodžio žymos failus. Perjungimų žurnalas (`target/stage1-switches-final.log`)

Fizinis įrenginio atjungimas tikrintoje konfigūracijoje buvo imituotas per klaidos kelią. Tikroji WASAPI išvestis po to sėkmingai atverta iš naujo. SMB patikra neatlikta, nes aplinkoje nebuvo prijungtos tinklo bendrinimo vietos. „openSUSE“ lieka vėlesnis platformos tikslas.

## 2 etapas · katalogas ir garso analizė · 2026-12-07

`vasilka-catalog` turi tris nuoseklias SQLite migracijas, vieną rašytoją, WAL ir skaitymo momentines kopijas. Tas pats failas gali priklausyti kelioms bibliotekoms. Rankinė informacija, naršymo projekcija, garso požymiai ir pertraukiami darbai saugomi atskirai. CLI palaiko `index`, `search`, `similar`, `peaks`, `tag`, `asset-user`, `exclusion`, `catalog-check`, `import-python`, `clap-check` ir `classify`. [Paleidimo komandos](README.md#bibliotekos-ir-analizė)

Rust dekodavimas generuoja visos trukmės pasirašytų kanalo ekstremumų piramidę ir atskirą iki 90 s DSP langą. Per WAV antraštes perduodamos kilpos, žymekliai ir bazinė nata. Panašumas remiasi versijuotais vektoriais ir grąžina atskirų aspektų balus, persveriamus be pakartotinės analizės. CLAP naudoja vietines ONNX sesijas bei versijuotą 48 kHz apdorojimą ir suderina akustines žymas su failų vardų, aplankų, DSP bei rankinėmis žymomis.

### Mastelio bandymai

| Sintetinė biblioteka | Pirmas darbas tikrinamame dydyje | Nekintanti biblioteka |
| --- | --- | --- |
| 30 000 WAV | 30 000 dekodavimų, 30 000 failo kontrolinių sumų, 405,86 s | 0 dekodavimų, 0 kontrolinių sumų, 11,67 s |
| 100 000 WAV | Pridėta 70 000 failų, 70 000 dekodavimų ir kontrolinių sumų, ankstesni 30 000 panaudoti iš naujo, 684,07 s | 0 dekodavimų, 0 kontrolinių sumų, 65,14 s |

100 000 įrašų DB vientisumo patikra grąžino `ok`, po 100 000 objektų, bibliotekos sąsajų, medijos įrašų ir bangos formų manifestų. Kiekvienas failas turėjo po vieną parengtą dekodavimo ir failo kontrolinės sumos darbą. Matavimai atlikti veikiant WASAPI bandymui. 30 000 pakartotinė eiga (`target/stage2-scale-30k-unchanged.json`) · 100 000 pakartotinė eiga (`target/stage2-scale-100k-unchanged.json`) · Vientisumo ataskaita (`target/stage2-scale-100k-check.json`)

Galutinė laida pakartotinai patikrino 100 000 failų per 78,79 s ir atliko 0 dekodavimų, 0 kontrolinių sumų bei 0 VPK įrašymų. Galutinės laidos pakartotinis indeksavimas (`target/stage2-scale-100k-release-unchanged.json`)

Pakeitus vieno WAV duomenis 100 000 failų bibliotekoje, vienam failui perskaičiuota analizė ir kontrolinė suma, 99 999 pakartotinai panaudoti. Priverstinai atnaujinus tą patį poaplankį kaip atskirą 500 failų biblioteką, perskaičiuoti 500 failų. Išjungus bandomąjį indeksavimo procesą, kataloge liko du parengti dekodavimai ir 30 pradėtų darbų. Pakartotinė eiga panaudojo tuos du rezultatus, užbaigė 23 likusius failus ir išlaikė rankinę žymą. 25 įrašai liko matomi ir kai poaplankio skaitymą blokavo NTFS teisės. Atkūrus teises, pakartotinis indeksavimas atliko nulinį dekodavimo ir kontrolinių sumų darbą. Pakeistas failas (`target/stage2-scale-100k-changed.json`) · Priverstinis poaplankio atnaujinimas (`target/stage2-scale-100k-forced-subtree.json`) · Proceso ir NTFS patikra (`target/stage2-recovery-acl.jsonl`)

Nepasiekiamo UNC kelio patikroje biblioteka pažymėta kaip atsijungusi ir išsaugotos visos 25 ankstesnės sąsajos. Veikiančio SMB šaltinio spartai ir atsijungimui skaitant duomenis reikės prieinamos bendrinamos vietos. Šioje aplinkoje „Windows“ neleido sukurti laikinos SMB vietos. UNC ataskaita (`target/stage2-unc-unavailable.json`)

### Dekoderiai ir vietinis CLAP

Praėjo 25 automatiniai testai, `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` ir `release` kompiliacija. Pasirinktinių kodekų matricos testas paleistas atskirai su vietine FFmpeg pora.

22 kodekų ir konteinerių atvejais nuo 0, 401, 4 073 ir paskutinio tikrinamo kadro nuskaityti PCM intervalai tiksliai sutapo su tiesiniu dekodavimu. Matrica apėmė PCM WAV, AIFF, AIFC, ADPCM, FLAC, CAF, MP3, MP2, AAC, ALAC, „Vorbis“, abu senus „Vorbis“ RIFF žymenis, „Opus“, AU ir WMA. Patikrinti tuščias bei nukirstas WAV. AU, WMA ir „Opus“ matuoti su pasirinktiniu FFmpeg dekoderiu. [Matricos generatorius](scripts/stage2_codecs.py) · [Persukimo patikra](crates/vasilka-media/tests/codecs.rs)

Su vietiniu „HTSAT unfused“ modeliu failui `bassline 2.wav` abi realizacijos priėmė žymą `bass`. Didžiausias 28 etikečių balų skirtumas buvo 0,000000080, normalizuotų 512 vektorių kosinusas viršijo 0,999999. Pakartotinis `classify` pakartotinai panaudojo vieną parengtą rezultatą. Rust rezultatas (`target/stage2-clap-rust.json`) · Python rezultatas (`target/stage2-clap-python.json`) · Pakartotinis klasifikavimas (`target/stage2-clap-classify-reuse.json`)

Visiems trims bandomiesiems garsams Rust ir Python priėmė tas pačias žymas. Pasirinktam „Kick“ mėginiui priimta `kicks`, o „Snare 22“ abi realizacijos priskyrė `toms` ir `bongos-congas`. Didžiausias balų skirtumas tarp visų trijų bandymų buvo 0,0000074. Automatinis testas tikrina ir logaritminio Mel spektro taškus pagal Python atskaitą. Trijų garsų palyginimas (`target/stage2-clap-parity.jsonl`)

### Python katalogas ir WASAPI

Iš nuoseklios Python v4 kopijos importuota 18 bibliotekų, 31 230 objektų ir bibliotekų sąsajų, 2 projektai su 7 elementais, 1 redagavimo versija ir 31 nuostata. Importuoti 30 951 „librosa“ vektoriai ir 30 886 CLAP vektoriai, ataskaitoje išskirti 279 nepasiekiami failų keliai. Vientisumo patikra grąžino `ok` ir 0 išorinių raktų klaidų. Kopijos SHA-256 po importo sutapo su ankstesne. Trijose bibliotekose patikrinti 520 importuotų `librosa` v3 kandidatų balai ir eiliškumas. Didžiausias atskirų balų skirtumas nuo Python buvo 0,00000090 iš 100. Galutinė importo ataskaita (`target/stage2-import-final.json`) · Panašumo balai (`target/stage2-python-similar-parity.jsonl`)

„Windows 11“ (26300) „Realtek“ WASAPI sesija veikė 3 600,154 s, konvertuodama stereo 44,1 kHz PCM24 WAV ir FLAC į stereo 48 kHz F32. Įrenginiui perduoti 172 800 576 PCM kadrai. Išvesties eilės ištuštėjimų, callback termino viršijimų ir prarastų diagnostikos įrašų buvo 0. Callback p99 buvo 10 µs. Vasilka proceso signale ir atskirai stebėtame įrenginio mikse sutapo po 167 248 langus. Kadrų poslinkių, nesutapimų bei grįžtamojo signalo `xrun` žymų buvo 0. Per sesiją baigta 3 741 indeksavimo eiga su 33 669 dekodavimais ir bangos formomis, taip pat 7 572 `similar` užklausos. Garso patikros žurnalas (`target/stage2-audio-gate/transport.log`) · Katalogo apkrovos žurnalas (`target/stage2-audio-gate/workload.jsonl`)

Originalaus `bassline 2.wav` WAV disko ir paruoštos RAM perklausos su −24 dB stiprinimu sutapo visuose 676 aktyviuose grįžtamojo signalo languose. Abu būdai pateikė po 691 401 kadrą ir išlaikė PCM tiekimą. Abiejų įrašų `xrun` žyma užfiksuota tik ties fiksavimo pradžia, kadre 0. Originalaus failo perklausos (`target/stage2-audio-gate/original.log`)

Galutinė laida pakartojo 65,150 s WAV ir FLAC srautą su katalogo apkrova. Sutapo visi 1 544 Vasilka proceso ir 1 545 bendro mikso tikrinimo langai. Pakartotinėje originalaus failo disko ir RAM perklausų poroje sutapo visi 675 langai. Per 1 000 perjungimų pradėta 1 001 atkūrimo karta, o po imituoto įrenginio praradimo tikroji WASAPI išvestis atverta antroje epochoje. PCM eilės ištuštėjimų ir callback terminų viršijimų nebuvo. Trumpa sesija (`target/stage2-final-audio/transport.log`) · Perjungimai (`target/stage2-final-audio/switches.log`) · Įrenginio atkūrimas (`target/stage2-final-audio/device-reopen.log`)

Per 60 pradžių p95 pagal įrenginio laiko žymas siekė 41,762 ms WAV su Vasilka talpykla, 41,663 ms WAV be jos ir 41,788 ms FLAC be jos. Išmatuota laikrodžio žymos paklaida buvo 0,938 ms su 26,667 ms riba. WAV su talpykla (`target/stage2-final-audio/cached-start.log`) · WAV be talpyklos (`target/stage2-final-audio/uncached-start.log`) · FLAC be talpyklos (`target/stage2-final-audio/flac-start.log`) · Laikrodžio žyma (`target/stage2-final-audio/marker.log`)

**Antro etapo „Windows 11“ priėmimas baigtas.** Veikianti SMB bendrinama vieta ir „openSUSE“ lieka atskiroms aplinkos patikroms. [Trečio etapo perdavimas](HANDOFF.md)

## 3 etapas · darbalaukio pagrindas ir „Explore“ · 2026-12-07

- `vasilka-desktop` atveria vietinį Rust katalogą. Įdiegtos bibliotekos, poaplankių sritys, puslapiais skaitomas virtualizuotas sąrašas, paieška, filtrai, mėgstamiausi, slėpimas ir atskiros rankinės žymos. „Similar“ pateikia penkis aspektus ir perskaičiuoja rikiavimą iš talpyklos. „Explore“ rodo natyviai nuskaitytas antraštes ir pasirinkto failo bangą. Darbo būsena saugoma kataloge.
- „Windows 11“ sintetiniame kataloge `target/stage3-smoke/catalog.sqlite` pradinį rinkinį sudarė 5 failai. Paieškos užklausa sumažino sąrašą iki 2 failų ir po naujo paleidimo grįžo kartu su pasirinktu failu. 95 s stereo banga siekė 1:35, matėsi RIFF žymeklis ir kilpa. Su „Realtek“ WASAPI 48 kHz išvestimi langas parodė grojimą, persukimą, judantį playhead ir sustabdymą. „Similar“ grąžino keturis kandidatus su aspektų balais.
- Per „Explore“ atvėrus aplanką sisteminiame „Windows“ dialoge, pasirinktoje srityje liko 1 iš 2 garso failų. Perklausa ir banga veikė iš „Explore“. Iki `Add as library` kataloge buvo 1 biblioteka, 5 failai ir 5 narystės. Po įtraukimo buvo 2 bibliotekos, tie patys 5 failai ir 7 narystės. SQLite patikra grąžino `ok`, išorinių raktų klaidų skaičius 0.
- `cargo test --workspace --locked --offline` praėjo 27 testai. Į juos įeina pasirinkto ID filtravimas, laiko juostos koordinačių ir tikslių stereo PCM kadrų patikros. `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` ir `cargo build --workspace --release --locked --offline` baigėsi sėkmingai. Atskirai praėjo anksčiau sugeneruotų FFmpeg kodekų dekodavimo ir persukimo matrica.
- Laukia „Projects“, redagavimas, versijos, įrašymas, eksportas, DAW perkėlimas, darbalaukio 30k/100k našumo ir garso grįžtamojo signalo matavimai bei „openSUSE“ patikra.
