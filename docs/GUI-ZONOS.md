# Vasilka GUI zonos

Zonų kodai žymi paskirtį. Aptariant variantus prie kodo galima pridėti varianto raidę. Pavyzdžiui, **AB1** yra A varianto kairioji navigacija.

```mermaid
flowchart TB
  subgraph Header["Viršutinė eilė"]
    direction LR
    A1["A1 · File ir View"] --- C1["C1 · Perklausa, Playback ir semplo vardas"]
  end
  subgraph Body["Darbo sritis"]
    direction LR
    Nav["B1 · Piktogramų juosta"]
    subgraph Browser["Naršymas"]
      direction TB
      B2["B2 · Aplankų medis"]
      B3["B3 · Žymų skydelis"]
      D4["D4 · Similarity aspects"]
    end
    subgraph Main["Pagrindinis plotas"]
      direction TB
      C2["C2 · Banga"] --- WaveTools["C3 · Waveform, Snap, Custom grid ir mastelis / C4 · Apžvalga"]
      WaveTools --- D1["D1 · Paieška ir filtrai"]
      D1 --- D2["D2 · Stulpeliai"] --- D3["D3 · Semplų eilutės"]
    end
    Panel["C5 · Redagavimo piktogramos ir įrankiai"]
    Nav ~~~ Browser ~~~ Main ~~~ Panel
  end
  Header --- Body --- E1["E1 · Būsena"]
```

## Zonų žodynas

| Kodas | Vardas | Kur ieškoti ir kas įeina |
| --- | --- | --- |
| **A1** | Programos meniu | „File“ ir „View“ virš naršymo skydelio. Perklausos grupė prasideda ties naršymo skydelio kraštu, o „Playback“ yra jos dešinėje. |
| **B1** | Navigacijos valdikliai | Siaura kairioji piktogramų juosta. Viršuje esantis „Expand view“ išskleidžia pavadinimus. Šioje juostoje yra „Libraries“, „Projects“, „Tags“ ir „Similarity aspects“. Apačioje esanti „Preferences“ piktograma atveria ir užveria nustatymus. „Favorites“ yra bibliotekų skydelyje, o „Explore“ atveriamas per „File“. |
| **B2** | Navigacijos medis | Kairiojo skydelio biblioteka ir jos aplankai, projektų hierarchija arba „Explore“ aplankai. Bibliotekos ir jų aplankai rodo semplų skaičius kursyvu laužtiniuose skliaustuose. Laikant „Shift“ ir paspaudus „Tags“, skydelis dalijamas su žymomis. „Libraries → More → Expand one folder at a time“ palieka atvertą vieną medžio šaką. |
| **B3** | Žymų skydelis | Atskiras kairiosios navigacijos skydelis. Viršuje yra „New“, „Assign“, „Remove“, „Reset“, „Single type“ ir „One-shot“ bei „Loop“ filtrai. Žymos slenkamos, o „Find a tag“ laukas pritvirtintas apačioje. |
| **C1** | Perklausa | A1 eilės tęsinys. Čia yra „Play“, „Stop“, „Loop“, „Clear playback start“, „Level“ ir „Playback“. Po „Playback“ meniu yra tarpas ir bangos piktograma prieš aktyvaus semplo vardą. |
| **C2** | Bangos drobė | Pagrindinis laiko ašies plotas. Banga, spektrograma, atranka, ciklas, WAV žymos, atkūrimo žymeklis ir apvalkalai. Atranka turi rankenėles apačioje, ciklas turi „Loop in“ ir „Loop out“ žymas, o WAV žymos turi punktyrines linijas. Ant tempiamos ribos kursorius keičiasi. |
| **C3** | Bangos valdikliai | Eilė prasideda mygtuku, kuris perjungia „Waveform“, „Spectrum“ ir „Dual“ ratu. Po jo eina „Snap“ ir „Custom grid“. Dešinėje yra „Auto fit“, „Zoom to selection“, „Zoom to start“ ir „Zoom to end“. |
| **C4** | Mastelio apžvalgos juosta | Siaura viso semplo apžvalga po drobe. Joje judinamas arba keičiamas matomas intervalas. |
| **C5** | Redagavimo skydelis | Dešiniosios juostos rodyklė perjungia piktogramas ir įrankių pavadinimus. Abiejų šoninių juostų plotis priklauso nuo šrifto ir ilgiausio pavadinimo. Paspaudus įrankį šalia atveriami jo nustatymai. Pakartotinis aktyvaus įrankio paspaudimas juos užveria. „View → Show Sample Edit“ valdo visos juostos matomumą. |
| **D1** | Paieškos ir filtrų juosta | Paieškos laukas, „Find similar“, „Random“, „Filters“ ir „Clear filters“. Po paieška rodomi aktyvūs filtrai, kuriuos galima nuimti spustelėjus. „Filters“ išskleidžia filtrų formą po paieška. „Clear filters“ atstato filtrus ir užbaigia „Similar“. |
| **D2** | Sąrašo antraštės | Stulpelių pavadinimai, rikiavimas, dydis ir matomumas. Tempiant antraštės dešinįjį kraštą plotis išsaugomas. Antraštės kontekstinio meniu „Reset column widths“ atkuria numatytąjį plotį. Stulpeliai proporcingai užpildo lango plotį be horizontalaus slinkimo. „Class“ naudoja impulso („One-shot“) ir ciklo („Loop“) piktogramas. „Aspects“ rodo semplo analizės duomenis. Panašumo paieška užpildo „Similarity“ ir parodo kandidatų palyginimo aspektus. |
| **D3** | Semplų eilutės | „Similar“ perrikiuoja tą patį katalogo sąrašą ir įkelia etaloną į pirmą eilutę. „Explore“ šiame plote rodo vietinius failus. Judant rodyklėmis sąrašas paslenkamas tiek, kad pasirinkta eilutė būtų matoma. |
| **D4** | „Similarity aspects“ | B1 piktograma „Similarity aspects“ iš karto atveria svorius. Po slankikliais rodoma viso skydelio turinio pločio 10 × 10 matrica. Pasirinkto rezultato grafikai rodomi virš svorių. |
| **E1** | Būsenos juosta | Apatinė lango eilė su įrašų skaičiumi, darbo eiga, pranešimais ir katalogo vardu. |

„Preferences“ langą, failų pasirinkimo langus ir kontekstinius meniu galima nurodyti pagal zoną, iš kurios jie atveriami. Pavyzdžiui, **B1 → Preferences → Taskbar settings** arba **D3 → semplo kontekstinis meniu**.

**B1 → Preferences → Recognition** rodo CLAP modelio pavadinimą, būseną, dydį ir keitimo, patikros bei atkūrimo veiksmus.

## Kaip nurodyti vietą

- **C2 dešinysis kraštas** – vieta bangos drobėje.
- **Tarp C3 ir C4** – tarpas tarp pritraukimo valdiklių ir mastelio apžvalgos.
- **C5 → Filters & EQ** – konkreti redagavimo skydelio skiltis.

Kodas žymi zonos paskirtį. Perkėlus ar pakeitus jos dydį, naudok tą patį kodą. Naują kodą pridėk naujai zonai ir kartu atnaujink paveikslėlį bei šį žodyną.
