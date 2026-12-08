# Vasilka GUI zonos

Zonų kodai žymi paskirtį. Aptariant variantus prie kodo galima pridėti varianto raidę. Pavyzdžiui, **AB1** yra A varianto kairioji navigacija.

```mermaid
flowchart TB
  subgraph Header["Viršutinė eilė"]
    direction LR
    A1["A1 · Programos meniu"] --- C1["C1 · Perklausa ir redagavimas"]
  end
  subgraph Body["Darbo sritis"]
    direction LR
    subgraph Left["Kairė"]
      B1["B1 · Piktogramų juosta"] --- B2["B2 · Aplankų medis"]
      B2 --- B3["B3 · Žymos"]
    end
    subgraph Main["Pagrindinis plotas"]
      C2["C2 · Banga"] --- Panel["C5 · Redagavimas / D4 · Panašumo aspektai"]
      C2 --- WaveTools["C3 · Snap / C4 · Apžvalga"]
      WaveTools --- D1["D1 · Paieška ir filtrai"]
      D1 --- D2["D2 · Stulpeliai"] --- D3["D3 · Semplų eilutės"]
    end
  end
  Header --- Body --- E1["E1 · Būsena"]
```

## Zonų žodynas

| Kodas | Vardas | Kur ieškoti ir kas įeina |
| --- | --- | --- |
| **A1** | Programos meniu | „File“, „View“ ir „Playback“ vienoje eilėje su C1. Grupes skiria vertikalios linijos. |
| **B1** | Navigacijos valdikliai | Siaura kairioji piktogramų juosta. Viršuje esantis „Expand view“ išskleidžia pavadinimus. Apačioje yra „Preferences“. Bibliotekų veiksmai „Add folder“, „Refresh“ ir „More“ rodomi prie medžio. |
| **B2** | Navigacijos medis | Kairiojo skydelio biblioteka ir jos aplankai, projektų hierarchija arba „Explore“ aplankai. |
| **B3** | Žymų skydelis | „Tags“ paieška, grupės, įtraukimo ir atmetimo žymos bei „New“, „Assign“ ir „Remove“. |
| **C1** | Perklausa ir redagavimas | A1 eilės tęsinys. Čia yra „Play“, „Stop“, „Loop“, „Record“, „Clear playback start“, lygio, bangos rodinio ir redagavimo valdikliai. Semplo vardas rodomas virš bangos. |
| **C2** | Bangos drobė | Pagrindinis laiko ašies plotas. Banga, spektrograma, atranka, kilpa, WAV žymės, playhead ir apvalkalai. |
| **C3** | „Snap“ ir „Custom grid“ | Pritraukimo režimai ir pasirinktinio tinklelio tempas, tiesiai virš mastelio apžvalgos. |
| **C4** | Mastelio apžvalgos juosta | Siaura viso semplo apžvalga po drobe. Joje judinamas arba keičiamas matomas intervalas. |
| **C5** | Redagavimo skydelis | Dešinė „Sample View“ pusė. Redagavimo skiltys, efektai, savybės, A/B veiksmai, versijos ir WAV eksportas. |
| **D1** | Paieškos ir filtrų juosta | Paieškos laukas, „Similar“, išskleidžiami filtrai, „Random“ ir „Clear filters“. Pastarasis atstato filtrus ir užbaigia „Similar“. |
| **D2** | Sąrašo antraštės | Stulpelių pavadinimai, rikiavimas, dydis ir matomumas. „Class“ reikšmės rodomos piktogramomis. „Similar“ režime sąrašo gale pridedamos aspektų ir bendro panašumo juostos. |
| **D3** | Semplų eilutės | „Similar“ perrikiuoja tą patį katalogo sąrašą ir įkelia etaloną į pirmą eilutę. „Explore“ šiame plote rodo vietinius failus. |
| **D4** | „Similarity aspects“ | Pasirinkto rezultato aspektų grafikai rodomi šalia bangos. Meniu „Adjust ranking“ atveria svorius ir jų 10 × 10 matricą. |
| **E1** | Būsenos juosta | Apatinė lango eilė su įrašų skaičiumi, darbo eiga, pranešimais ir katalogo vardu. |

„Preferences“ langą, failų pasirinkimo langus ir kontekstinius meniu galima nurodyti pagal zoną, iš kurios jie atveriami. Pavyzdžiui, **B1 → Preferences → Taskbar settings** arba **D3 → semplo kontekstinis meniu**.

## Kaip nurodyti vietą

- **C2 dešinysis kraštas** – vieta bangos drobėje.
- **Tarp C3 ir C4** – tarpas tarp pritraukimo valdiklių ir mastelio apžvalgos.
- **C5 → Filters & EQ** – konkreti redagavimo skydelio skiltis.

Kodas žymi zonos paskirtį. Perkėlus ar pakeitus jos dydį, naudok tą patį kodą. Naują kodą pridėk naujai zonai ir kartu atnaujink paveikslėlį bei šį žodyną.
