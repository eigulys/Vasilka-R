# Vasilka projekto klausimai

## 1 raundas. Pirmojo etapo atskaitos taškai

Atsakymą įrašyk prie klausimo. „Taip“ patvirtina pasiūlytą variantą.

### Q1. Python atskaitos šaltinis

Ar gali nurodyti nuorodą arba vietinį kelią į Python Vasilka `0.7.0.dev6` ties `e462c4f` ir gruodžio 6 d. perdavimo užrašus? Šalia projekto esanti lapkričio 17 d. peržiūros kopija pagal jos manifestą remiasi `0.7.0.dev4`.

**Siūlymas.** Pateikti tikslią kopiją iki garso diagnostikos palyginimo ir elgsenos perkėlimo. Jei jos nebeturi, parašyk, kurią kopiją laikyti atskaita.

**Atsakymas.**
Python vasilka yra D:\Documents\ChatGPT\sample manager\Vasilka, šį aplanką prisegiau ir prie šio projekto.

### Q2. Windows strigimo atkūrimas

Ar `bassline 2.wav` ir WASAPI išvestis, kurioje girdėjosi strigimas, dar prieinami palyginamajam testui?

**Siūlymas.** Jei abu prieinami, įrašyk failo kelią ir „Windows“ rodomą įrenginio pavadinimą. Pirminiam matavimui naudokime tą patį failą ir įrenginį. Jei originalo naudoti negalima, sugeneruosime 14,404 s, 44,1 kHz stereo PCM24 atitikmenį bendram patvarumo testui.

**Atsakymas.**
bassline 2 sample įkėliau į projekto aplanką: D:\Documents\AI projektai\Vasilka 2\User\Sample
jei reiks daugiau sample bandymam, juos rasi: D:\Sample lib

### Q3. Linux atskaitos aplinka

Ar pirmajam Linux realaus garso testui tinka **Ubuntu 26.04 LTS su PipeWire**? Jei turi konkrečią Linux darbo stotį ar distribuciją, įrašyk ją prie atsakymo.

**Siūlymas.** Šią aplinką laikyti pirmu Linux atskaitos tašku. Galutinę garso išvesties sąsają pasirinkti pagal 1 etapo matavimus. [Ubuntu 26.04 LTS](https://lists.ubuntu.com/archives/ubuntu-announce/2026-April/000323.html) · [Ubuntu garso sistemos planas](https://discourse.ubuntu.com/t/ubuntu-26-04-lts-the-roadmap/72740)

**Atsakymas.**
Šiuo metu neturiu linux aplinkos testavimui. norėčiau jog programa būtų palaikoma opensuse aplinkoje, kurią kartais naudoju. Bet tai yra labiau "nice to have" pirmumas yra Windows 11

### Sutarti atskaitos taškai

- Python atskaita patvirtinta ties `e462c4f`. Gruodžio 6 d. perdavimo užrašai yra prisegtoje Python projekto kopijoje.
- Atkūrimo atskaita yra `User/Sample/bassline 2.wav`. Pirmiems nutildytiems bandymams pasirinkta dabartinė numatytoji „Garsiakalbiai (Realtek(R) Audio)“ WASAPI išvestis.
- Pirmiausia kuriame ir tikriname „Windows 11“. „openSUSE“ patikrinsime vėliau, kai bus prieinama bandymų aplinka.

## 2 raundas. WASAPI bandymas su garsu

### Q4. Garsinis bandymas

Ar galima per „Garsiakalbiai (Realtek(R) Audio)“ du kartus paleisti `bassline 2.wav` su garsu, apie 14,4 s kiekvieną kartą, matuojant WASAPI grįžtamąjį signalą?

**Siūlymas.** Pradėti nuo −24 dB stiprinimo. Vieną kartą groti iš disko ir vieną kartą iš paruošto RAM, abiem kartais naudoti 48 kHz. Jei strigimas anksčiau pasireiškė kitoje išvestyje, įrašyk jos pavadinimą.

**Atsakymas.**
Taip

Abu Q4 bandymai atlikti. [Matavimai](STATUS.md#garsinis-wasapi-bandymas--2026-12-06)

### Q5. Tiesioginis abiejų WASAPI įrašų palyginimas

Ar galima atlikti dar vieną patvirtinto failo perklausų porą per tą pačią „Realtek“ išvestį, šįkart tiesiogiai palyginant disko ir RAM bandymų grįžtamuosius signalus?

**Siūlymas.** Naudoti naują `--compare-modes` komandą su tais pačiais 48 kHz ir −24 dB nustatymais. Jei girdėjai trūkį per kurį nors ankstesnį bandymą, prie atsakymo gali nurodyti kurį.

**Atsakymas.**
visada gali atlikti visus testus, klausti nereikia

## 3 raundas. Antro etapo sprendimai

### Q6. Į WAV įrašytos bazinės natos prioritetas

Ar galiojanti `smpl` bazinė nata turi būti svarbesnė už failo pavadinime nurodytą natą arba tonaciją?

**Dabartinė tvarka.** Rankinis MIDI nustatymas, failo pavadinimas, `smpl` bazinė nata, garso įvertis. Žinomos oktavos, tonacijos klasė ir garso įvertis rodomi su atskira kilme. Pavadinime esanti tonacija be oktavos palieka MIDI reikšmę tuščią.

**Atsakymas.**

### Q7. Papildomų dekoderių ir CLAP pateikimas

Ar diegimo paketas turi pateikti FFmpeg ir „ONNX Runtime“, ar juos įjungs naudotojas pats?

**Dabartinė tvarka.** Katalogas ir pagrindiniai kodekai veikia iš karto. FFmpeg galima rasti per `PATH` arba nurodyti `VASILKA_FFMPEG` ir `VASILKA_FFPROBE`. Vietiniam CLAP nurodomi modelio aplankas ir „ONNX Runtime“ biblioteka. Sprendimo reikės prieš ruošiant trečio etapo diegimo paketą.

**Atsakymas.**

### Q8. Alternatyvūs CLAP modeliai ir apdorojimo profilis

Ar pirmoji darbalaukio laida turi rodyti Python programoje naudotą pasirinktinį `robust-v1` profilį?

**Dabartinė tvarka.** Rust adapteris naudoja patikrintą 48 kHz HF „unfused“ modelio apdorojimą ir versijuoja savo vektorius pagal modelį, apdorojimą bei vykdymo aplinką. Python v4 vektoriai saugomi atskiroje suderinamumo grupėje.

**Atsakymas.**
