# ScribeHook (Rust) – projekt

Data: 2026-12-18 · Status: zaakceptowany (2026-12-18)

## 1. Cel i powód

Notatka głosowa jednym skrótem klawiszowym: **szybki start → nagrywanie → stop → transkrypcja (ElevenLabs Scribe) → wysyłka samego tekstu na webhook (Make / n8n)**. To zachowanie bazowe jest nienaruszalne.

Prototyp w AutoHotkey (`ScribeHook.ahk`) potwierdził przepływ, ale ujawnił słabości: trzy procesy sklejone plikami tymczasowymi (AHK + ffmpeg + curl), ~1,5 s opóźnienia startu mikrofonu przez dshow, mikrofon wskazywany kruchą nazwą, klucz API jawnym tekstem i w linii poleceń, brak kolejki/ponawiania, pliki w `%TEMP%` (czyszczonym przez system), konfiguracja w kodzie.

Użytkownik wybrał: **jedna natywna aplikacja Windows w Rust** (zamiast wzmacniania AHK lub przeniesienia logiki do n8n). Priorytety: **stabilność, bezpieczeństwo, elastyczność**. Ustawienia robione głównie raz, na starcie; potem tylko używanie. Funkcje będą dokładane iteracyjnie.

## 2. Cele, nie-cele, anty-cele

**Cele**
- Start nagrywania odczuwalnie natychmiastowy (cel: < 300 ms od skrótu do realnego zapisu próbek).
- Żadne nagranie nie ginie: przetrwa brak sieci, błąd API, restart aplikacji i komputera.
- Sekrety (klucz API, URL webhooka, sekret HMAC) nigdy jawnym tekstem na dysku, w logach ani w linii poleceń.
- Konfiguracja przez okno ustawień, bez edycji plików; wszystkie braki pokazane naraz (wymóg z prototypu).
- Architektura gotowa na kolejne funkcje (inni dostawcy transkrypcji, inne cele, profile).

**Nie-cele (na teraz)**
- Inne systemy niż Windows 10/11 x64.
- Lokalna transkrypcja (Whisper) – przewidziane miejsce w architekturze, bez implementacji.
- Instalator MSI, auto-aktualizacja, podpis kodu.
- Edycja transkrypcji przed wysłaniem.

**Anty-cele (porażka, nawet jeśli „działa”)**
- Utracone nagranie.
- Widget kradnący fokus z aplikacji, w której użytkownik pisze.
- Sekret lub treść notatki w logu.
- Modalne okna błędów przerywające pracę.

## 3. Ograniczenia

- Rust stable (zainstalowany: cargo 1.91). Windows x64. Jeden plik `.exe`, bez runtime'ów i zewnętrznych programów.
- Mikrofon docelowy: Ünicode USB Mic (USB); musi działać z dowolnym urządzeniem wejściowym.
- API: `POST https://api.elevenlabs.io/v1/speech-to-text`, nagłówek `xi-api-key`, multipart (`model_id`, `file`, `file_format` = `pcm_s16le_16` | `other`, opcjonalnie `language_code`, `tag_audio_events`, `timestamps_granularity`).
- Webhook: HTTP POST JSON UTF-8; sukces = 2xx.
- Użytkownik ma inne skrypty AHK: zajęte `^!q`, `^+r`, `F13`, `F14`. Domyślny skrót `Ctrl+Alt+R` jest wolny.

## 4. Rozważone podejścia (decyzja użytkownika)

| Podejście | Za | Przeciw |
|---|---|---|
| A. Wzmocniony AHK | najszybciej | dalej ffmpeg/curl, hack z Ctrl+C, słaba testowalność |
| **B. Natywna aplikacja (wybrane)** | stabilność, WASAPI, bezpieczne sekrety, kolejka, testy | najwięcej pracy na start |
| C. Chudy klient + logika w n8n | klucz poza laptopem, funkcje w n8n | audio przez dodatkowy serwer, limity plików w Make, i tak potrzebna kolejka |

Język w B: C# vs Rust – **wybrany Rust** (mały samodzielny exe, niskie zasoby, surowy kompilator; koszt: trudniejsze GUI).

## 5. Architektura

Jeden proces, trzy wątki logiczne:

```
 ┌──────────── wątek UI (event loop) ────────────┐
 │ globalny skrót · ikona w trayu · widget ·     │
 │ okno ustawień · powiadomienia                 │
 └──────────▲───────────────────┬────────────────┘
            │ zdarzenia (kanał)  │ komendy (kanał)
 ┌──────────┴─────────┐  ┌──────▼─────────────────────────┐
 │ Recorder (wątek)   │  │ Pipeline worker (wątek/tokio)  │
 │ WASAPI → WAV na    │  │ kolejka zadań na dysku:        │
 │ dysk na bieżąco    │  │ Transcriber → Sink             │
 └────────────────────┘  │ ponawianie z backoffem         │
                         └────────────────────────────────┘
```

Moduły (crate binarny z wewnętrznymi modułami; podział na workspace – decyzja wykonawcy):
- `config` – ustawienia (JSON) + walidacja zwracająca **listę wszystkich** problemów.
- `secrets` – sekrety w Windows Credential Manager (DPAPI pod spodem).
- `audio` – enumeracja urządzeń, nagrywanie, resampling, zapis WAV.
- `pipeline` – kolejka zadań, maszyna stanów, ponawianie.
- `transcribe` – trait `Transcriber` + implementacja `ElevenLabs`.
- `sink` – trait `Sink` + implementacja `Webhook`.
- `ui` – tray, widget, ustawienia, skrót, powiadomienia.
- `logging` – logi plikowe z rotacją.

Traity `Transcriber` i `Sink` to punkty rozszerzeń pod przyszłe funkcje (lokalny Whisper, kilka webhooków, profile z różnymi skrótami/celami).

## 6. Szczegóły

### 6.1 Nagrywanie
- WASAPI shared-mode capture przez crate `wasapi` (bezpośredni dostęp do **stabilnego ID urządzenia**).
- **Wybór mikrofonu – trzy grupy (wymóg użytkownika):**
  - **Preferowane** – uporządkowana lista; używany jest pierwszy podłączony z listy.
  - **Zablokowane** – nigdy nieużywane, także awaryjnie.
  - **Neutralne** – wszystkie pozostałe, w tym urządzenia nowe/nieznane.
  - Urządzenia zapamiętywane po ID (z ostatnią znaną nazwą, żeby niepodłączone były widoczne na liście w ustawieniach).
  - Widget przy starcie nagrania pokazuje krótko nazwę użytego mikrofonu (np. „REC · USB Mic”).
  - **Brak podłączonego preferowanego mikrofonu → nagrywanie NIE startuje (decyzja użytkownika).** Pokazuje się okienko: „Żaden z preferowanych mikrofonów nie jest podłączony” + lista aktualnie podłączonych (z grupą: neutralny/zablokowany) i przyciski **„Ustawienia mikrofonów”** (otwiera okno główne od razu na sekcji mikrofonów, gdzie można zmienić grupy, w tym odblokować urządzenie) oraz **„Zamknij”**. Neutralne mikrofony nigdy nie są używane automatycznie – tylko po dodaniu ich do preferowanych. Ponowne wciśnięcie skrótu przy otwartym okienku nie otwiera drugiego, tylko je przywołuje.
  - Ustawienia: lista wszystkich znanych mikrofonów z poziomem na żywo, przyciskami ↑/↓ (kolejność preferowanych) i wyborem grupy.
- **Klient audio otwierany przy starcie aplikacji i przy zmianie urządzenia, ale strumień startowany dopiero skrótem** (cel < 300 ms). Mikrofon nie jest aktywny między nagraniami (ikona prywatności Windows nie świeci stale). Jeśli pomiar w spike'u pokaże, że samo `Start()` jest wolne, decyzję wraca do użytkownika (patrz §9).
- **Jakość nagrania – wybór w ustawieniach (wymóg użytkownika):**

  | Jakość | Plik na dysku | Wysyłka do ElevenLabs | Rozmiar |
  |---|---|---|---|
  | **16 kHz (domyślna, zalecana)** | WAV 16-bit mono | surowe PCM, `file_format=pcm_s16le_16` (format rekomendowany przez ElevenLabs, niższe opóźnienie) | ≈ 1,9 MB/min |
  | 24 kHz | WAV 16-bit mono | cały plik WAV, `file_format=other` | ≈ 2,9 MB/min |
  | 48 kHz | WAV 16-bit mono | cały plik WAV, `file_format=other` | ≈ 5,8 MB/min |

  Uzasadnienie domyślnej: pasmo do 8 kHz zawiera informację potrzebną do rozpoznania mowy; ElevenLabs wskazuje 16 kHz/16-bit/mono jako jedyny natywny format batch i „najlepszy balans” w API realtime. Wyższe jakości mają sens głównie dla odsłuchu/archiwum. W ustawieniach przy wyborze krótki opis tych kompromisów.
  - Zmiana jakości dotyczy kolejnych nagrań; `job.json` zapisuje częstotliwość i sposób wysyłki każdego zadania, więc kolejka działa niezależnie od bieżącego ustawienia.
- **Resampling z natywnej częstotliwości urządzenia (np. 48 kHz) obowiązkowo przez `rubato` z filtrem antyaliasingowym** (resampler sinc / FFT). Prymitywne decymowanie jest niedozwolone – aliasing pogarsza transkrypcję. Przy jakości równej częstotliwości urządzenia resampling pomijany. Downmix do mono: średnia kanałów.
- **Zapis WAV 16-bit przyrostowo na dysk w trakcie nagrania** (`hound`) – awaria aplikacji nie traci nagrania; WAV pozostaje odtwarzalny.
- **Bez kodowania do FLAC** (decyzja użytkownika): mniej elementów i ścieżek błędu. Przy 16 kHz wysyłane są same próbki z chunka `data` pliku WAV (offset odczytany z nagłówka, nie zakładany na sztywno 44 B).
- Limit długości nagrania: konfigurowalny (domyślnie 30 min), po nim automatyczny stop i wysyłka.
- Odłączenie mikrofonu w trakcie: stop, zachowanie tego co nagrane, zadanie trafia do kolejki, powiadomienie.

### 6.2 Kolejka i ponawianie (serce stabilności)
- Katalog `%LOCALAPPDATA%\ScribeHook\jobs\<id>\` per nagranie: `audio.wav`, `job.json` (stan, próby, ostatni błąd, transkrypcja).
- `id` = UUID v7 (sortowalny czasowo).
- Stany: `Recording → Recorded → Transcribed → Delivered` (+ `Failed` po wyczerpaniu prób, + `Discarded`). Zapis `job.json` atomowo (zapis do pliku tymczasowego + rename).
- **Transkrypcja zapisywana w zadaniu** – ponowienie webhooka nie wywołuje ponownie ElevenLabs (koszt).
- Ponawiane: błędy sieci, timeouty, HTTP 408/429/5xx. Backoff: 10 s, 30 s, 2 min, 10 min, 30 min, potem co 1 h; maks. 24 h, potem `Failed`. 4xx (poza 408/429) → od razu `Failed` (zły klucz/URL – ponawianie nic nie da).
- Po starcie aplikacji: wznowienie wszystkich niedokończonych zadań; `Recording` bez działającego nagrania → `Recorded` (to, co zapisane).
- Zadania przetwarzane po kolei (FIFO), jedno naraz.
- Sukces → przeniesienie do archiwum (jeśli włączone, §6.8a) albo usunięcie katalogu zadania. `Discarded` → usunięcie od razu. Pełne reguły usuwania: §6.2a.
- **`Failed` nigdy nie jest usuwane automatycznie** (anty-cel: utracone nagranie) – tylko ręcznie „Usuń” z menu. Gdy zadania `Failed` są starsze niż N dni (domyślnie 7), ikona traya i powiadomienie o tym przypominają.
- Każde `Failed` ma przyczynę: `Config` (401/403/404, brak klucza/URL), `Content` (pusta transkrypcja, 4xx dotyczące pliku), `Exhausted` (wyczerpane ponawianie). **Zapis zmienionych ustawień (klucz, URL, model) automatycznie wznawia zadania `Failed/Config`**; pozostałe – ręcznie „Ponów” (pojedynczo lub wszystkie). Tabela kod HTTP → klasa błędu w jednym miejscu.

### 6.2a Reguły usuwania (zebrane w jednym miejscu)

Zasada: **automatycznie znika tylko to, co dotarło do celu, co użytkownik sam odrzucił, albo co wypadło z archiwum według jego limitów.**

| Sytuacja | Co | Kiedy |
|---|---|---|
| Dostarczone (2xx) | katalog zadania | od razu; przy włączonym archiwum – przeniesienie do archiwum zamiast usunięcia |
| „Odrzuć” | nagranie | od razu, nic nie jest wysyłane |
| `Failed` | nic automatycznie | tylko ręcznie; przypomnienie po 7 dniach |
| Awaria / restart w trakcie nagrania | nic | zapisany fragment trafia do kolejki |
| Brak miejsca (blokada) | nic | aplikacja nigdy nie zwalnia miejsca kosztem kolejki |
| **Nagrania testowe** (np. „Test ElevenLabs” w ustawieniach) | nagranie i odpowiedź | **od razu po teście**; nigdy nie trafiają do kolejki, archiwum ani na webhook |
| Archiwum | najstarsze wpisy | według limitu dni LUB liczby wpisów (§6.8a) |
| Logi | pliki logów | po 14 dniach |

- **Ręczne „Usuń”** (menu traya / zakładka statusu): potwierdzenie przy każdej pojedynczej notatce `Failed`; dodatkowo **„Usuń wszystkie błędne (N)”** z liczbą w potwierdzeniu. To samo dla wpisów archiwum („Usuń”, „Wyczyść archiwum (N)”).
- **Sposób usuwania:** zwykłe usunięcie z pominięciem Kosza. Bez bezpiecznego nadpisywania (na SSD nie daje gwarancji); ochrona treści na dysku = przyszłe szyfrowanie plików (poza zakresem).
- Wszystkie reguły w kodzie w jednym module (`retention`) – jedna tabela polityk, a nie rozproszone `if`-y.

### 6.3 Transkrypcja (ElevenLabs)
- `reqwest` (rustls), multipart; `model_id` (domyślnie `scribe_v1`), `language_code` (puste = autodetekcja), `tag_audio_events=false`, `timestamps_granularity=none`.
- Timeouty: połączenie 15 s, całość zależna od długości nagrania (min. 120 s).
- Pusta transkrypcja → zadanie `Failed` z komunikatem „pusta transkrypcja” (audio zachowane).

### 6.4 Webhook
Payload (zgodny wstecznie z prototypem – pierwsze cztery pola bez zmian):
```json
{
  "text": "…",
  "timestamp": "2026-12-18 10:00:00",
  "duration_sec": 12,
  "source": "windows-scribehook",
  "id": "0193…-uuid-v7",
  "schema_version": 1,
  "recorded_at": "2026-12-18T10:00:00+01:00",
  "language": "pol",
  "app_version": "0.1.0"
}
```
- Nagłówki: `Content-Type: application/json; charset=utf-8`, `Idempotency-Key: <id>`.
- **Opcjonalny podpis HMAC** (gdy ustawiony sekret): `X-ScribeHook-Timestamp: <unix>`, `X-ScribeHook-Signature: sha256=<hex(HMAC_SHA256(secret, timestamp + "." + body))>`. Instrukcja weryfikacji w n8n w README.
- `source` konfigurowalny.
- Żaden scenariusz Make/n8n nie odbiera jeszcze danych z prototypu (potwierdzone przez użytkownika) – zmiana `source` i nowe pola/nagłówki nie wymagają migracji po stronie odbiorcy.

### 6.5 Sekrety i prywatność
- Klucz ElevenLabs, URL webhooka i sekret HMAC w **Windows Credential Manager** (crate `keyring`), nigdy w `settings.json`.
- Logi: nigdy sekrety, nigdy treść transkrypcji; URL webhooka maskowany (tylko host).
- Audio i transkrypcje tylko w `%LOCALAPPDATA%\ScribeHook` (ACL per użytkownik); po dostarczeniu usuwane albo przenoszone do archiwum z limitem (§6.2a, §6.8a). Archiwum oznacza świadome przechowywanie treści notatek na dysku. Szyfrowanie plików audio na dysku – poza zakresem (opcja na później).
- HTTPS wymuszony dla ElevenLabs; dla webhooka ostrzeżenie w ustawieniach przy `http://`.

### 6.6 Ustawienia i pierwsze uruchomienie
- `%LOCALAPPDATA%\ScribeHook\settings.json` (nie-sekretne): skrót, grupy mikrofonów (ID + ostatnia nazwa), język, model, source, limity, retencja, flagi okna i startu, pozycje i rozmiary okien (widget, okno główne, okienko braku mikrofonu), `schema_version` ustawień (migracje).
- Pierwsze uruchomienie lub błędna konfiguracja → otwiera się okno ustawień z **listą wszystkich problemów naraz** (wymóg użytkownika).
- Okno ustawień: lista mikrofonów w trzech grupach (§6.1) + **wskaźnik poziomu na żywo**, pola sekretów (maskowane), skrót (pole „naciśnij kombinację” – lub tekst, decyzja wykonawcy), język, „Test ElevenLabs” (krótkie nagranie testowe → pokazuje transkrypcję), „Test webhooka” (wysyła payload z `"test": true`), flagi okna i startu (poniżej).
- Ustawienia działają bez restartu aplikacji.
- **Flagi okna i startu (wymóg użytkownika, każda osobno włączana w ustawieniach):**
  - **Start z Windows** – wpis w `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (bez uprawnień administratora); aplikacja przy włączaniu flagi zapisuje aktualną ścieżkę exe i poprawia ją przy starcie, jeśli plik przeniesiono.
  - **Start zminimalizowany** – po uruchomieniu żadne okno się nie pokazuje, aplikacja od razu działa w trayu (skrót aktywny). Wyjątek: brakująca/błędna konfiguracja zawsze otwiera okno z listą problemów.
  - **Zamknięcie okna = minimalizacja do traya** – przycisk ✕ chowa okno, aplikacja działa dalej; zakończenie tylko z menu traya „Wyjście”. Gdy flaga wyłączona, ✕ kończy aplikację (z potwierdzeniem, jeśli trwa nagrywanie lub kolejka nie jest pusta).
  - Domyślnie przy pierwszym uruchomieniu: start z Windows – wyłączony (użytkownik włącza świadomie), start zminimalizowany – włączony, zamknięcie = minimalizacja – włączone.
- Okno główne = okno ustawień z zakładką statusu (kolejka, ostatnie błędy); otwierane z traya lub dwuklikiem ikony.

### 6.7 Widget i tray
- Widget: mały, bez ramki, zawsze na wierzchu, półprzezroczysty ciemny, domyślnie prawy dolny róg obszaru roboczego, **nigdy nie przejmuje fokusu**.
  - „Uruchamianie…” (żółty) → `● REC 00:00` (czerwony, od momentu realnego zapisu) → po stopie: „Zapisano – przetwarzam” → znika po ~1,5 s.
  - Przyciski: **„Zatrzymaj i wyślij”** (= skrót), **„Odrzuć”** (stop, usunięcie, bez wysyłki).
- **Zmiana względem prototypu (moja decyzja):** po stopie widget nie blokuje się na czas transkrypcji/wysyłki – praca idzie w tle przez kolejkę, a skrót od razu pozwala nagrać kolejną notatkę. Status przetwarzania: ikona traya (normalna / przetwarzanie / błąd) + powiadomienie Windows przy sukcesie (opcjonalne) i błędzie.
- **Pozycje okien zapamiętywane między uruchomieniami (wymóg użytkownika):** widget, okno główne (pozycja + rozmiar + ostatnia zakładka) i okienko braku mikrofonu. Zapis do `settings.json` po zakończeniu przeciągania/zmiany rozmiaru (z opóźnieniem ~500 ms, nie przy każdym pikselu) oraz przy wyjściu. Przy odtwarzaniu: jeśli zapisana pozycja nie mieści się na żadnym obecnym monitorze (odłączony monitor, zmiana rozdzielczości/DPI), okno wraca do pozycji domyślnej na monitorze głównym; pozycje zapisywane w pikselach fizycznych razem z identyfikatorem monitora. Opcja w menu traya „Przywróć domyślną pozycję widgetu”.
- Menu traya: Nagraj/Zatrzymaj · Kolejka (N oczekujących, M błędów) → Ponów wszystkie / Otwórz folder · Ustawienia · Otwórz log · Wyjście.
- Pojedyncza instancja (named mutex); druga instancja otwiera ustawienia pierwszej lub po prostu kończy się.

### 6.8 Logi
- `tracing` + `tracing-appender`, rotacja dzienna, 14 dni, `%LOCALAPPDATA%\ScribeHook\logs`.
- Panic hook: zapis do logu + powiadomienie; zadania na dysku przetrwają.

### 6.8a Przechowywanie i wolne miejsce na dysku (wymóg użytkownika)

**Lokalizacje**
- **Folder roboczy** (kolejka: trwające nagranie, zadania oczekujące i `Failed`) – domyślnie `%LOCALAPPDATA%\ScribeHook\jobs`, zmienialny w ustawieniach.
- **Archiwum (wymóg użytkownika)** – po udanym dostarczeniu zadanie trafia do archiwum zamiast być usunięte.
  - Wpis = katalog `<folder archiwum>\YYYY-MM\<YYYY-MM-DD_HH-mm-ss>_<id>\` z `audio.wav`, `transcript.txt` (UTF-8) i `meta.json` (wysłany payload + data dostarczenia + jakość).
  - Domyślnie: **włączone**, folder `%LOCALAPPDATA%\ScribeHook\archive`, zmienialny (te same reguły walidacji co folder roboczy, poza zakazem dysku sieciowego – dla archiwum tylko ostrzeżenie).
  - **Limit: X dni LUB X wpisów – usuwanie odpala ten, który zostanie spełniony pierwszy (decyzja użytkownika).** Wpis jest usuwany, gdy jest starszy niż X dni **albo** gdy wpisów jest więcej niż X (wtedy najstarsze ponad limit). Domyślnie 30 dni / 500 wpisów (moja propozycja). Każdy z limitów można wyłączyć (0 = bez limitu); oba wyłączone → ostrzeżenie w ustawieniach o nieograniczonym wzroście.
  - Sprzątanie: przy starcie, po każdym dodaniu wpisu i raz na dobę.
  - Przeniesienie do archiwum na tym samym wolumenie = rename; na innym = kopia + weryfikacja + usunięcie zadania. Błąd archiwizacji nie cofa dostarczenia: zadanie zostaje w folderze roboczym jako `Delivered` + ostrzeżenie, ponowna próba przy następnym sprzątaniu.
  - Przy ostrzeżeniu o niskim miejscu powiadomienie podaje rozmiar archiwum i oferuje „Otwórz archiwum” – bez automatycznego czyszczenia.
- Walidacja folderu przy wyborze: zapisywalny; **dysk sieciowy odrzucany dla folderu roboczego**; ostrzeżenie dla folderów synchronizowanych z chmurą (OneDrive/Dropbox/Google Drive – wykrycie po znanych ścieżkach/zmiennych środowiskowych, np. `%OneDrive%`).
- Zmiana folderu roboczego: przeniesienie kolejki tylko w stanie bezczynności; ten sam wolumen → rename, inny → kopia + weryfikacja (rozmiar/sumy) + usunięcie źródła.

**Zapotrzebowanie:** WAV mono 16-bit ≈ 1,9 / 2,9 / 5,8 MB/min (16 / 24 / 48 kHz); brak plików pośrednich (bez FLAC). Najgorszy przypadek przy limicie 30 min: ≈ 58 / 86 / 173 MB na zadanie.

**Dwa progi wolnego miejsca (decyzja użytkownika):**
- **Ostrzeżenie** – stała wartość, domyślnie **2 GB**: żółta ikona traya + powiadomienie; nagrywanie dalej możliwe.
- **Blokada** – tryb do wyboru w ustawieniach:
  - **Stała wartość** – domyślnie **500 MB** (wartość użytkownika; tryb domyślny),
  - **Obliczana z limitu nagrania** – 2 × najgorszy przypadek jednego zadania przy **bieżącej jakości** (MB/min jakości × limit min × 2; przy 30 min: ≈ 115 / 173 / 346 MB dla 16 / 24 / 48 kHz), nigdy poniżej 200 MB (moja decyzja – minimum bezpieczeństwa dla systemu).
  - Poniżej blokady: nowe nagranie nie startuje (okienko z informacją i przyciskiem „Otwórz folder roboczy”); trwające nagranie jest automatycznie zatrzymywane, zapisywane i trafia do kolejki + powiadomienie.
- Walidacja: próg ostrzeżenia musi być większy od (obliczonej) blokady – inaczej błąd w zbiorczej liście problemów ustawień. Ustawienia pokazują obliczoną wartość blokady na żywo.
- Sprawdzanie: przy starcie, przed każdym nagraniem, co 30 s w trakcie nagrania, co 5 min gdy kolejka nie jest pusta; dla każdego wolumenu z folderem roboczym/archiwum.

### 6.8b Język interfejsu (wymóg użytkownika)
- Wszystkie teksty aplikacji (widget, menu traya, okno główne/ustawienia, okienka, powiadomienia, komunikaty błędów i walidacji) **po polsku i po angielsku**.
- Wybór w ustawieniach: **Polski / English / Systemowy** (domyślnie Systemowy: polski, gdy język interfejsu Windows to polski, w innym razie angielski). Zmiana działa od razu, bez restartu.
- Rdzeń (konfiguracja, kolejka, transkrypcja, webhook) **nie zwraca gotowych zdań**, tylko kody/enumy z parametrami (np. `Problem::ApiKeyMissing`, `StageError { class, http_status, detail }`); tłumaczy je wyłącznie warstwa UI. Dzięki temu dodanie trzeciego języka nie dotyka logiki.
- Teksty w jednym module (`i18n`): enum kluczy + tabela per język sprawdzana przez kompilator (brak tłumaczenia = błąd kompilacji, nie pusty napis w aplikacji).
- Niezależne od języka interfejsu: język transkrypcji (`language_code` dla ElevenLabs), treść wysyłana na webhook, logi (zawsze po angielsku – łatwiejsze szukanie błędów).

### 6.9 Stos UI (ryzyko techniczne nr 1)
Propozycja: `winit` + `egui` (przez `eframe` lub ręczną integrację) + `tray-icon` + `global-hotkey` (crate'y z ekosystemu Tauri) we wspólnej pętli zdarzeń; widget jako okno z `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` (ustawiane przez `windows`/`raw-window-handle`, jeśli winit nie wystawia).

**Faza 0 – spike (wyrzucany):** jedna pętla zdarzeń z trayem, globalnym skrótem, widgetem bez fokusu (sprawdzić w Notatniku, że pisanie nie jest przerywane), oknem ustawień otwieranym/zamykanym bez kończenia aplikacji, oraz pomiar czasu startu WASAPI. Jeśli integracja egui/eframe okaże się krucha, alternatywa: widget i ustawienia w czystym Win32 (`windows` crate) – wybór należy do wykonawcy na podstawie spike'u, z krótką notatką w repo.

## 7. Testy
- Jednostkowe: walidacja konfiguracji (wszystkie błędy naraz), maszyna stanów zadań, harmonogram backoffu, klasyfikacja błędów (ponawialny / nie), budowa payloadu i escapowanie UTF-8, podpis HMAC (wektor testowy), migracje `settings.json`.
- Integracyjne: `wiremock` udający ElevenLabs i webhook (sukces, 429, 500, 401, timeout, pusta transkrypcja), wznowienie kolejki po „restarcie” (nowa instancja workera na tym samym katalogu).
- Audio: resampling 48→16/24 kHz na wygenerowanym sinusie (brak aliasingu – sygnał powyżej nowego Nyquista wytłumiony), poprawny odczyt offsetu chunka `data`, długość nagrania po resamplingu; nagrywanie z prawdziwego mikrofonu – lista kontrolna ręczna.
- Lista kontrolna ręczna w repo: fokus, przeciąganie, odłączenie mikrofonu, brak sieci → powrót sieci, restart komputera z zadaniem w kolejce.

## 8. Repozytorium i dystrybucja
- Repo git w `<repo>` (dziś nie jest repozytorium – do zainicjowania). Prototyp AHK przeniesiony do `prototype/` jako referencja.
- `cargo build --release`, `windows_subsystem = "windows"`, ikona i manifest (DPI-aware, `asInvoker`).
- Wynik: jeden `scribehook.exe`. Instalacja = skopiowanie + włączenie autostartu w ustawieniach.

## 9. Decyzje pozostawione wykonawcy
- Podział na moduły vs workspace; wybór konkretnego resamplera; dokładne wersje crate'ów.
- egui vs czysty Win32 dla UI – na podstawie spike'u (Faza 0).
- Format pola skrótu w ustawieniach.
- Jeśli spike pokaże, że start strumienia WASAPI przekracza ~300 ms nawet z wcześniej otwartym klientem: **wrócić do użytkownika** z wyborem „mikrofon stale otwarty (szybciej, ikona prywatności świeci)” vs „akceptujemy opóźnienie + sygnał dźwiękowy”.

## 10. Co dalej (poza tym projektem)
Kolejne iteracje użytkownika nieznane w chwili pisania; architektura zakłada: profile (różne skróty → różne webhooki/języki), dodatkowi dostawcy transkrypcji, akcje po transkrypcji (np. schowek), historia notatek.
