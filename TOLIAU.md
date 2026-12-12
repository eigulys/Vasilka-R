# Vasilka darbai

## 2026-12-12 · v0.2.0

- [x] Supakuotas išbandytas CLAP HTSAT unfused modelis su ONNX Runtime, būtinais „Visual C++“ failais ir FFmpeg garso įrankiais. ZIP nėra vartotojo katalogo, talpyklų ar nuostatų.
- [x] Sutikrinta konkreti „Xenova“ versija, failų kilmė ir licencijų tekstai. [Pastaba dėl konversijos](docs/THIRD-PARTY.md)
- [x] Abu paleidimo būdai randa perkeltą komplektą. Modelis tikrinamas fone. Pirmas skenavimas naudoja CLAP, išjungimas bei išorinis pasirinkimas išlieka.
- [x] „Preferences → Recognition“ rodo modelio vardą, būseną ir dydį. Galima pakeisti, išbandyti, išjungti ir grįžti prie komplekto.
- [x] „Download CLAP model“ ir „Repair“ tęsia nutrūkusį siuntimą, tikrina failus bei atlieka bandomąjį skaičiavimą. DSP ir žymos pagal failų vardus veikia nepriklausomai.
- [x] Patikrinti paleidimo, perkėlimo, pirmos analizės, keitimo, atkūrimo ir pakartotinio paleidimo scenarijai atskiroje kopijoje. Naujoje [„Windows“ virtualioje mašinoje](https://github.com/eigulys/Vasilka-R/actions/runs/48979298101) patikrintas CLAP paleidimas be tinklo ir pasiekiamo „Python“. [Dydžiai, aplinka ir rezultatai](STATUS.md)

Ankstesnių užduočių rezultatai yra [leidimų istorijoje](CHANGELOG.md). Naudojimas aprašytas [vadove](README.md), darbo perdavimas yra [HANDOFF.md](HANDOFF.md).

## Kitai iteracijai

- Įvertinti „Snare 22“ klasifikaciją didesnėje žymėtoje imtyje. Išsaugoti trijų atskaitos semplų palyginimą.
- Atskirai išmatuoti šalto ir pakartotinio naršymo delsą su didelėmis bibliotekomis.
- Patikrinti vilkimą į išorinę DAW ir „openSUSE“, kai bus prieinamos atitinkamos aplinkos.
