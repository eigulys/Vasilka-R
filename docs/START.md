# Vasilka 0.2.0 · Windows 11 x64

1. Išskleisk visą ZIP į rašomą aplanką, pavyzdžiui, „Dokumentai / Vasilka“. Paleisk `Vasilka.cmd` arba `vasilka-desktop.exe`. Administratorius, „Python“ ir internetas įprastam darbui nereikalingi.
2. Kairėje atverk „Libraries“, pridėk semplų aplanką ir pasirink eilutę perklausai. Pirmiausia atsiranda failai, bangos bei DSP duomenys. CLAP žymas papildo fone. Pirmą kartą programa dar paruošia žymų etalonus.
3. „Preferences → Recognition“ rodo modelį, būseną ir dydį. „Test on selected sample“ patikrina pasirinktą garsą. „Analyze library“ klasifikuoja jau įtrauktus semplus. Atpažinimas gali klysti, žymas taisyk per „Edit tags“.
4. „CLAP model folder…“ leidžia pasirinkti suderinamą „unfused“ modelį. „Use bundled model“ grąžina komplekto modelį. „Disable CLAP“ palieka DSP bei žymas pagal failų vardus. Pasirinkimas išlieka kitą kartą paleidus programą.
5. Trūkstant failų arba jiems sugedus spausk „Download CLAP model“ ar „Repair“. Tik šiam veiksmui reikės interneto. Atsisiuntimas iš „Hugging Face“ ir, jei reikia, „PyPI“ patikrinamas pagal SHA-256. Nutrūkus ryšiui paspausk dar kartą. Atkūrimui palik bent 700 MB papildomos vietos. Naudok tik patikimus išorinius modelius ir bibliotekas. Pakeitęs ONNX biblioteką paleisk programą iš naujo.

## Duomenys ir atnaujinimas

Uždaryk programą. Pasidaryk ankstesnio `data` aplanko kopiją ir nukopijuok visą aplanką į naujo leidimo katalogą prieš pirmą paleidimą. Senos versijos katalogą programa atnaujina automatiškai. Perkeliant programą į kitą vietą kartu perkelk `data`, `models`, `runtime`, `portable.ini` ir visus kitus paketo failus. Semplai lieka pradinėse vietose, jų keliai kataloge absoliutūs.

Ankstesnės kūrimo versijos katalogą gali rasti `.local/catalog-rust.sqlite`. Pasirenkama `--catalog` nuostata turi pirmenybę prieš `VASILKA_RUST_HOME`, tada naudojamas paketo `data/catalog-rust.sqlite`. Vien žodyną su kategorijomis perkelia „File → Export user tags…“ ir „Import user tags…“.

[Naudojimo vadovas](https://github.com/eigulys/Vasilka-R/blob/v0.2.0/README.md) · [Komponentai ir licencijos](THIRD-PARTY.md)
