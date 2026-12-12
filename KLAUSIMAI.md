# Projekto sprendimai

## Patvirtinta

| Sritis | Sprendimas |
| --- | --- |
| Atskaita | Atskira „Python Vasilka“ 0.7.0.dev6 kopija ties `e462c4f`. Importuojant originalas atveriamas tik skaityti. |
| Platformos | Pirmenybė „Windows 11 x64“. „openSUSE“ lauks atskiros patikros. |
| Garso patikra | Vietinis `User/Sample/bassline 2.wav` ir „Realtek“ WASAPI. Testai leidžiami. [Matavimai](STATUS.md) |
| v0.2.0 formatas | Išskleidžiamas ZIP. Diegimo vedlio nereikia. |
| Komplektas | Įtraukiami FFmpeg garso įrankiai, ONNX Runtime ir šeši nepakeisti „Xenova“ CLAP failai. [Platinimo pagrindas ir autorystė](docs/THIRD-PARTY.md) |
| Atpažinimas | Pirmasis skenavimas naudoja komplekto modelį. Palaikomas išjungimas, išorinis modelis ir pasirenkamas „robust-v1“ profilis. |

## Likęs produkto klausimas

Kai skiriasi failo varde esanti nata ir WAV `smpl` bazinė nata, kurią naudoti pirmiausia? Dabartinė tvarka išlaiko rankinio nustatymo, failo pavadinimo, `smpl` ir garso įverčio eilę. Šis leidimas jos nekeičia.
