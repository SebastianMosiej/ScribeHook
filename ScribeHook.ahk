; =============================================================================
;  ScribeHook – notatki głosowe -> ElevenLabs Scribe -> webhook (Make / n8n)
;  AutoHotkey v2
; =============================================================================
;
;  INSTRUKCJA URUCHOMIENIA
;  -----------------------
;  1. Zainstaluj AutoHotkey v2 (https://www.autohotkey.com) oraz ffmpeg
;     (np. `winget install Gyan.FFmpeg`) i upewnij się, że `ffmpeg` jest w PATH
;     (albo wpisz pełną ścieżkę w FFMPEG_PATH poniżej).
;     curl.exe jest wbudowany w Windows 10 (1803+) / Windows 11.
;  2. Sprawdź dokładną nazwę mikrofonu dla DirectShow:
;        ffmpeg -hide_banner -list_devices true -f dshow -i dummy
;     W sekcji "DirectShow audio devices" znajdziesz np.:
;        [dshow] "Microphone (USB Audio Device)" (audio)
;     Skopiuj tekst w cudzysłowie (bez cudzysłowów) do MIC_NAME.
;     Szybki test nagrywania (5 s):
;        ffmpeg -f dshow -i audio="Microphone (USB Audio Device)" -t 5 test.mp3
;  3. Uzupełnij ELEVENLABS_API_KEY i WEBHOOK_URL w sekcji KONFIGURACJA.
;  4. Uruchom skrypt dwuklikiem. Przy starcie sprawdzane są naraz: ffmpeg (+ enkoder MP3),
;     mikrofon, curl, klucz API i webhook – wszystkie braki pokażą się w JEDNYM oknie.
;  5. Ctrl+Alt+R (REC_HOTKEY) – start nagrywania; ponownie Ctrl+Alt+R (lub przycisk
;     "Zatrzymaj i wyślij") – stop, transkrypcja i wysyłka na webhook.
;     "Odrzuć" – przerywa nagranie i kasuje plik bez wysyłania.
;  Autostart: skrót do skryptu w folderze shell:startup (Win+R -> shell:startup).
;
;  Webhook otrzymuje JSON (UTF-8):
;    { "text": "...", "timestamp": "YYYY-MM-DD HH:mm:ss",
;      "duration_sec": 12, "source": "windows-ahk" }
; =============================================================================

#Requires AutoHotkey v2.0
#SingleInstance Force
Persistent

; =============================================================================
;  KONFIGURACJA
; =============================================================================
REC_HOTKEY          := "^!r"                      ; Ctrl+Alt+R – start / stop
; Nazwa urządzenia DirectShow – sprawdź: ffmpeg -list_devices true -f dshow -i dummy
MIC_NAME            := "Microphone (Ünicode USB Mic)"
OUTPUT_DIR          := A_Temp "\VoiceNotes"       ; folder tymczasowy nagrań
ELEVENLABS_API_KEY  := "TUTAJ_TWOJ_KLUCZ"
ELEVENLABS_MODEL_ID := "scribe_v1"
ELEVENLABS_LANG     := "pl"                       ; "" = autodetekcja języka
WEBHOOK_URL         := "https://hook.eu2.make.com/TWOJ_WEBHOOK"
AUDIO_BITRATE       := "64k"                      ; mono, w zupełności wystarcza dla mowy
FFMPEG_PATH         := "ffmpeg"                   ; lub pełna ścieżka do ffmpeg.exe

; --- opcje dodatkowe ---------------------------------------------------------
CURL_PATH             := A_WinDir "\System32\curl.exe"
SOURCE_TAG            := "windows-ahk"
ELEVENLABS_TAG_EVENTS := false                    ; true = znaczniki typu (śmiech)
ELEVENLABS_TIMEOUT    := 300                      ; s – maks. czas transkrypcji
WEBHOOK_TIMEOUT       := 30                       ; s
FFMPEG_STOP_TIMEOUT   := 4                        ; s – czekanie na łagodne zamknięcie

; =============================================================================
;  STAN
; =============================================================================
gState      := "idle"        ; idle | recording | processing
gDepsOk     := false
gRecLive    := false         ; true, gdy ffmpeg faktycznie zaczął zapisywać
gPid        := 0
gAudioFile  := ""
gStartTick  := 0
gStartStamp := ""

gWidget     := ""
gDot        := ""
gLblStatus  := ""
gBtnStop    := ""
gBtnDiscard := ""

WIDGET_W := 254
WIDGET_H := 80

COLOR_REC  := "FF3B30"
COLOR_BUSY := "FFCC00"
COLOR_OK   := "34C759"

; =============================================================================
;  START
; =============================================================================
Hotkey(REC_HOTKEY, (*) => ToggleRecording())
OnMessage(0x0201, OnWidgetLButtonDown)   ; WM_LBUTTONDOWN – przeciąganie widgetu
OnExit(OnScriptExit)

A_IconTip := "ScribeHook – " REC_HOTKEY " start/stop nagrywania"
A_TrayMenu.Insert("1&", "Otwórz folder nagrań", OpenOutputDir)
A_TrayMenu.Insert("2&")
ValidateConfig()

; =============================================================================
;  LOGIKA GŁÓWNA
; =============================================================================
ToggleRecording() {
    global gState
    switch gState {
        case "idle":      StartRecording()
        case "recording": StopAndProcess()
        default:          SoundBeep(400, 120)   ; trwa przetwarzanie – ignoruj
    }
}

StartRecording() {
    global gState, gPid, gAudioFile, gStartTick, gStartStamp
    SetTimer(HideWidgetDelayed, 0)

    ; Jeśli przy starcie czegoś brakowało – sprawdź ponownie wszystko naraz.
    if (!gDepsOk && !ValidateConfig(false))
        return

    try DirCreate(OUTPUT_DIR)
    catch as e {
        ShowError("Przygotowanie", "Nie można utworzyć folderu:`n" OUTPUT_DIR "`n`n" e.Message)
        return
    }

    stamp := FormatTime(, "yyyy-MM-dd_HH-mm-ss")
    base  := OUTPUT_DIR "\" stamp
    n := 1
    while FileExist(base ".mp3")
        base := OUTPUT_DIR "\" stamp "_" (++n)

    audioFile := base ".mp3"
    cmd := Format('"{1}" -hide_banner -nostats -loglevel error -f dshow -i audio="{2}" '
                . '-ac 1 -c:a libmp3lame -b:a {3} -y "{4}"'
                , FFMPEG_PATH, MIC_NAME, AUDIO_BITRATE, audioFile)
    try Run(cmd, OUTPUT_DIR, "Hide", &pid)
    catch as e {
        ShowError("Nagrywanie (ffmpeg)", "Nie udało się uruchomić ffmpeg.`n"
            . "Sprawdź FFMPEG_PATH (" FFMPEG_PATH ").`n`n" e.Message)
        return
    }

    gPid        := pid
    gAudioFile  := audioFile
    gStartTick  := A_TickCount
    gStartStamp := FormatTime(, "yyyy-MM-dd HH:mm:ss")
    gState      := "recording"
    gRecLive    := false

    ShowWidget()
    ; dshow potrzebuje ~1-2 s na otwarcie mikrofonu – czerwone REC pokażemy
    ; dopiero, gdy ffmpeg faktycznie zacznie zapisywać plik.
    SetWidgetStatus(COLOR_BUSY, "Uruchamianie mikrofonu...", true)
    SetTimer(CheckRecordingLive, 100)
    SetTimer(UpdateTimer, 1000)
}

CheckRecordingLive() {
    global gRecLive, gStartTick
    if (gState != "recording") {
        SetTimer(CheckRecordingLive, 0)
        return
    }
    if (FileExist(gAudioFile) && FileGetSize(gAudioFile) > 0) {
        SetTimer(CheckRecordingLive, 0)
        gRecLive := true
        gStartTick := A_TickCount
        SoundBeep(880, 60)                       ; sygnał: można mówić
        SetWidgetStatus(COLOR_REC, "REC 00:00", true)
    }
}

StopAndProcess() {
    global gState, gPid
    if (gState != "recording")
        return
    gState := "processing"
    SetTimer(UpdateTimer, 0)
    durationSec := (A_TickCount - gStartTick) // 1000

    SetWidgetStatus(COLOR_BUSY, "Zatrzymywanie...", false)
    StopFfmpeg(gPid)
    gPid := 0

    if (!FileExist(gAudioFile) || FileGetSize(gAudioFile) < 1024) {
        FailProcessing("Nagrywanie (ffmpeg)", "Plik nagrania nie powstał lub jest pusty.`n"
            . "Sprawdź MIC_NAME (" MIC_NAME ").")
        return
    }

    ; --- 1. Transkrypcja ---
    SetWidgetStatus(COLOR_BUSY, "Transkrypcja...", false)
    tr := TranscribeAudio(gAudioFile)
    if !tr.ok {
        FailProcessing("ElevenLabs (transkrypcja)", tr.error)
        return
    }

    ; --- 2. Webhook ---
    SetWidgetStatus(COLOR_BUSY, "Wysyłanie...", false)
    wh := SendToWebhook(tr.text, gStartStamp, durationSec, gAudioFile)
    if !wh.ok {
        txtFile := SubStr(gAudioFile, 1, -4) ".txt"
        try {
            f := FileOpen(txtFile, "w", "UTF-8")
            f.Write(tr.text)
            f.Close()
        }
        FailProcessing("Webhook", wh.error "`n`nTranskrypcja zapisana w:`n" txtFile)
        return
    }

    ; --- 3. Sukces: sprzątanie ---
    DeleteFiles(gAudioFile, tr.respFile)
    SetWidgetStatus(COLOR_OK, "Wysłano ✔", false)
    gState := "idle"
    SetTimer(HideWidgetDelayed, -1500)
}

DiscardRecording() {
    global gState, gPid
    if (gState != "recording")
        return
    gState := "processing"
    SetTimer(UpdateTimer, 0)
    SetWidgetStatus(COLOR_BUSY, "Odrzucanie...", false)

    ; Plik i tak jest kasowany – nie trzeba łagodnego zamykania.
    if (gPid && ProcessExist(gPid)) {
        ProcessClose(gPid)
        ProcessWaitClose(gPid, 2)
    }
    gPid := 0
    DeleteFiles(gAudioFile)
    HideWidget()
    gState := "idle"
}

FailProcessing(stage, details) {
    global gState
    SetTimer(UpdateTimer, 0)
    HideWidget()
    gState := "idle"
    ShowError(stage, details "`n`nPlik audio został zachowany:`n" gAudioFile)
}

OnFfmpegDied() {
    global gState, gPid
    SetTimer(UpdateTimer, 0)
    elapsed := (A_TickCount - gStartTick) // 1000
    gState := "idle"
    gPid := 0
    HideWidget()

    msg := "ffmpeg nieoczekiwanie zakończył nagrywanie."
    if (elapsed < 5)
        msg .= "`n`nNajczęstsza przyczyna: zła nazwa mikrofonu w MIC_NAME (" MIC_NAME ").`n"
             . "Sprawdź ją komendą:`n  ffmpeg -list_devices true -f dshow -i dummy"
    if (FileExist(gAudioFile) && FileGetSize(gAudioFile) > 0)
        msg .= "`n`nCzęściowe nagranie:`n" gAudioFile
    else
        DeleteFiles(gAudioFile)
    ShowError("Nagrywanie (ffmpeg)", msg)
}

; =============================================================================
;  ZATRZYMYWANIE FFMPEG
; =============================================================================
; ffmpeg po Ctrl+C kończy kodowanie i poprawnie domyka plik. Ponieważ proces
; działa w ukrytej konsoli, podpinamy się do niej i wysyłamy CTRL_C_EVENT.
StopFfmpeg(pid) {
    if (!pid || !ProcessExist(pid))
        return true

    ; 1) Ctrl+C w konsoli ffmpeg
    DllCall("FreeConsole")
    if DllCall("AttachConsole", "UInt", pid) {
        DllCall("SetConsoleCtrlHandler", "Ptr", 0, "Int", true)    ; sami ignorujemy Ctrl+C
        DllCall("GenerateConsoleCtrlEvent", "UInt", 0, "UInt", 0)  ; CTRL_C_EVENT
        closed := !ProcessWaitClose(pid, FFMPEG_STOP_TIMEOUT)
        DllCall("FreeConsole")
        DllCall("SetConsoleCtrlHandler", "Ptr", 0, "Int", false)
        if closed
            return true
    }

    ; 2) WM_CLOSE do (ukrytego) okna konsoli -> CTRL_CLOSE_EVENT
    prev := DetectHiddenWindows(true)
    try WinClose("ahk_pid " pid)
    DetectHiddenWindows(prev)
    if !ProcessWaitClose(pid, 3)
        return true

    ; 3) Ostateczność – twarde zamknięcie (MP3 zwykle pozostaje odtwarzalny)
    ProcessClose(pid)
    ProcessWaitClose(pid, 2)
    return false
}

; =============================================================================
;  ELEVENLABS
; =============================================================================
TranscribeAudio(audioFile) {
    if (ELEVENLABS_API_KEY = "" || ELEVENLABS_API_KEY = "TUTAJ_TWOJ_KLUCZ")
        return {ok: false, error: "Brak klucza API – uzupełnij ELEVENLABS_API_KEY."}

    base     := SubStr(audioFile, 1, -4)
    respFile := base "_elevenlabs.json"
    hdrFile  := base "_elevenlabs.hdr"
    errFile  := base "_elevenlabs.err"

    args := '-sS -X POST "https://api.elevenlabs.io/v1/speech-to-text"'
          . ' --connect-timeout 15 --max-time ' ELEVENLABS_TIMEOUT
          . ' -H "xi-api-key: ' ELEVENLABS_API_KEY '"'
          . ' -H "Expect:"'
          . ' -F "model_id=' ELEVENLABS_MODEL_ID '"'
          . ' -F "tag_audio_events=' (ELEVENLABS_TAG_EVENTS ? "true" : "false") '"'
          . ' -F "timestamps_granularity=none"'
    if (ELEVENLABS_LANG != "")
        args .= ' -F "language_code=' ELEVENLABS_LANG '"'
    args .= ' -F "file=@' audioFile ';type=audio/mpeg"'
          . ' -D "' hdrFile '" -o "' respFile '" --stderr "' errFile '"'

    r := RunCurl(args, hdrFile, respFile, errFile)
    DeleteFiles(hdrFile, errFile)

    if (r.exit != 0)
        return {ok: false, error: "Błąd sieci / curl (kod " r.exit "): " r.stderr}
    if (r.http < 200 || r.http >= 300)
        return {ok: false, error: "HTTP " r.http "`n" SubStr(r.body, 1, 600)}

    try data := Json.Parse(r.body)
    catch as e
        return {ok: false, error: "Nieprawidłowy JSON w odpowiedzi: " e.Message}

    if !(data is Map && data.Has("text"))
        return {ok: false, error: 'Brak pola "text" w odpowiedzi:`n' SubStr(r.body, 1, 600)}

    text := Trim(data["text"], " `t`r`n")
    if (text = "")
        return {ok: false, error: "ElevenLabs zwrócił pustą transkrypcję (cisza / zły mikrofon?)."}

    return {ok: true, text: text, respFile: respFile}
}

; =============================================================================
;  WEBHOOK
; =============================================================================
SendToWebhook(text, timestamp, durationSec, audioFile) {
    base        := SubStr(audioFile, 1, -4)
    payloadFile := base "_webhook_payload.json"
    respFile    := base "_webhook_resp.txt"
    hdrFile     := base "_webhook.hdr"
    errFile     := base "_webhook.err"

    payload := '{"text":"' JsonEscape(text) '"'
             . ',"timestamp":"' JsonEscape(timestamp) '"'
             . ',"duration_sec":' Integer(durationSec)
             . ',"source":"' JsonEscape(SOURCE_TAG) '"}'

    try {
        f := FileOpen(payloadFile, "w", "UTF-8-RAW")   ; UTF-8 bez BOM
        f.Write(payload)
        f.Close()
    } catch as e {
        return {ok: false, error: "Nie można zapisać payloadu: " e.Message}
    }

    args := '-sS -X POST "' WEBHOOK_URL '"'
          . ' --connect-timeout 15 --max-time ' WEBHOOK_TIMEOUT
          . ' -H "Content-Type: application/json; charset=utf-8"'
          . ' --data-binary "@' payloadFile '"'
          . ' -D "' hdrFile '" -o "' respFile '" --stderr "' errFile '"'

    r := RunCurl(args, hdrFile, respFile, errFile)
    DeleteFiles(payloadFile, respFile, hdrFile, errFile)

    if (r.exit != 0)
        return {ok: false, error: "Błąd sieci / curl (kod " r.exit "): " r.stderr}
    if (r.http < 200 || r.http >= 300)
        return {ok: false, error: "HTTP " r.http "`n" SubStr(r.body, 1, 600)}
    return {ok: true}
}

; =============================================================================
;  CURL – pomocnicze
; =============================================================================
RunCurl(args, hdrFile, respFile, errFile) {
    try exitCode := RunWait('"' CURL_PATH '" ' args, , "Hide")
    catch as e
        return {exit: -1, http: 0, body: "", stderr: "nie można uruchomić curl.exe: " e.Message}
    return {
        exit:   exitCode,
        http:   ReadHttpStatus(hdrFile),
        body:   FileExist(respFile) ? FileRead(respFile, "UTF-8") : "",
        stderr: FileExist(errFile) ? Trim(FileRead(errFile, "UTF-8"), " `r`n") : ""
    }
}

; Ostatnia linia statusu (pomija ewentualne "HTTP/1.1 100 Continue").
ReadHttpStatus(hdrFile) {
    if !FileExist(hdrFile)
        return 0
    code := 0
    Loop Parse FileRead(hdrFile, "UTF-8"), "`n", "`r" {
        if RegExMatch(A_LoopField, "^HTTP/\S+\s+(\d{3})", &m)
            code := Integer(m[1])
    }
    return code
}

; =============================================================================
;  WIDGET
; =============================================================================
ShowWidget() {
    global gWidget
    if !IsObject(gWidget)
        BuildWidget()

    SetWidgetStatus(COLOR_REC, "REC 00:00", true)
    MonitorGetWorkArea(MonitorGetPrimary(), &l, &t, &r, &b)
    x := r - WIDGET_W - 12
    y := b - WIDGET_H - 12
    gWidget.Show(Format("x{} y{} w{} h{} NoActivate", x, y, WIDGET_W, WIDGET_H))
    WinSetTransparent(225, gWidget)
}

BuildWidget() {
    global gWidget, gDot, gLblStatus, gBtnStop, gBtnDiscard
    gWidget := Gui("+AlwaysOnTop -Caption +ToolWindow", "ScribeHook")
    gWidget.BackColor := "1E1E1E"

    gWidget.SetFont("s14 c" COLOR_REC, "Segoe UI")
    gDot := gWidget.AddText("x12 y6 w22 h28 BackgroundTrans", "●")

    gWidget.SetFont("s11 bold cF2F2F2", "Segoe UI")
    gLblStatus := gWidget.AddText("x38 y10 w205 h22 BackgroundTrans", "REC 00:00")

    gWidget.SetFont("s9 norm", "Segoe UI")
    gBtnStop    := gWidget.AddButton("x10 y42 w142 h28", "Zatrzymaj i wyślij")
    gBtnDiscard := gWidget.AddButton("x158 y42 w86 h28", "Odrzuć")
    gBtnStop.OnEvent("Click", (*) => StopAndProcess())
    gBtnDiscard.OnEvent("Click", (*) => DiscardRecording())

    ; Zaokrąglone rogi w Windows 11 (bez efektu na Windows 10)
    try DllCall("dwmapi\DwmSetWindowAttribute", "Ptr", gWidget.Hwnd
        , "UInt", 33, "Int*", 2, "UInt", 4)
}

SetWidgetStatus(color, text, buttonsEnabled) {
    if !IsObject(gWidget)
        return
    gDot.SetFont("c" color)
    gLblStatus.Value := text
    gBtnStop.Enabled := buttonsEnabled
    gBtnDiscard.Enabled := buttonsEnabled
}

HideWidget() {
    if IsObject(gWidget)
        gWidget.Hide()
}

HideWidgetDelayed() {
    if (gState = "idle")
        HideWidget()
}

UpdateTimer() {
    if (gState != "recording") {
        SetTimer(UpdateTimer, 0)
        return
    }
    if !ProcessExist(gPid) {
        OnFfmpegDied()
        return
    }
    if gRecLive
        gLblStatus.Value := "REC " FormatDuration((A_TickCount - gStartTick) // 1000)
}

; Przeciąganie widgetu za tło / kropkę / etykietę
OnWidgetLButtonDown(wParam, lParam, msg, hwnd) {
    if !IsObject(gWidget)
        return
    if (hwnd = gWidget.Hwnd || hwnd = gDot.Hwnd || hwnd = gLblStatus.Hwnd) {
        PostMessage(0xA1, 2, 0, , "ahk_id " gWidget.Hwnd)   ; WM_NCLBUTTONDOWN, HTCAPTION
        return 0
    }
}

; =============================================================================
;  NARZĘDZIA
; =============================================================================
FormatDuration(sec) {
    if (sec >= 3600)
        return Format("{:d}:{:02d}:{:02d}", sec // 3600, Mod(sec // 60, 60), Mod(sec, 60))
    return Format("{:02d}:{:02d}", sec // 60, Mod(sec, 60))
}

JsonEscape(str) {
    str := StrReplace(str, "\", "\\")
    str := StrReplace(str, '"', '\"')
    str := StrReplace(str, "`r", "\r")
    str := StrReplace(str, "`n", "\n")
    str := StrReplace(str, "`t", "\t")
    str := StrReplace(str, "`b", "\b")
    str := StrReplace(str, "`f", "\f")
    while RegExMatch(str, "[\x01-\x1F]", &m)
        str := StrReplace(str, m[0], Format("\u{:04X}", Ord(m[0])))
    return str
}

DeleteFiles(paths*) {
    for p in paths {
        if (p = "")
            continue
        Loop 10 {
            if !FileExist(p)
                break
            try {
                FileDelete(p)
                break
            }
            Sleep(100)      ; plik może być jeszcze chwilę zablokowany
        }
    }
}

ShowError(stage, details) {
    MsgBox("Etap: " stage "`n`n" details, "ScribeHook – błąd", 0x10 | 0x40000)
}

OpenOutputDir(*) {
    try DirCreate(OUTPUT_DIR)
    Run(OUTPUT_DIR)
}

; -----------------------------------------------------------------------------
;  KONTROLA ZALEŻNOŚCI – zbiera WSZYSTKIE braki naraz i pokazuje jedno okno.
;  Zwraca true, gdy wszystko jest w porządku.
; -----------------------------------------------------------------------------
ValidateConfig(showOkTip := true) {
    global FFMPEG_PATH, CURL_PATH, gDepsOk
    problems := []

    ; --- ffmpeg ---
    ffmpeg := ResolveExe(FFMPEG_PATH)
    if (ffmpeg = "") {
        problems.Push("FFMPEG: nie znaleziono programu „" FFMPEG_PATH "”.`n"
            . "   → Zainstaluj:  winget install Gyan.FFmpeg  (potem wyloguj się / uruchom ponownie skrypt)`n"
            . "   → albo wpisz pełną ścieżkę w FFMPEG_PATH, np. C:\ffmpeg\bin\ffmpeg.exe")
    } else {
        FFMPEG_PATH := ffmpeg
        encoders := CaptureOutput('"' ffmpeg '" -hide_banner -encoders')
        if !InStr(encoders, "libmp3lame")
            problems.Push("FFMPEG: ta kompilacja nie ma enkodera MP3 (libmp3lame).`n"
                . "   → Zainstaluj pełną wersję, np.  winget install Gyan.FFmpeg")

        devs := ListDshowAudioDevices(ffmpeg)
        if !HasValue(devs, MIC_NAME) {
            msg := "MIKROFON: nie znaleziono urządzenia „" MIC_NAME "” (MIC_NAME).`n"
            if devs.Length {
                msg .= "   → Wpisz w MIC_NAME jedną z dostępnych nazw:"
                for d in devs
                    msg .= "`n        " d
            } else {
                msg .= "   → ffmpeg nie widzi żadnego mikrofonu – podłącz urządzenie i sprawdź:`n"
                    . "        ffmpeg -list_devices true -f dshow -i dummy"
            }
            problems.Push(msg)
        }
    }

    ; --- curl ---
    curl := ResolveExe(CURL_PATH)
    if (curl = "")
        curl := ResolveExe("curl.exe")
    if (curl = "")
        problems.Push("CURL: nie znaleziono curl.exe (" CURL_PATH ").`n"
            . "   → Windows 10 1803+ / 11 ma go wbudowanego; w innym przypadku:  winget install cURL.cURL`n"
            . "   → albo wpisz pełną ścieżkę w CURL_PATH")
    else
        CURL_PATH := curl

    ; --- konfiguracja ---
    if (ELEVENLABS_API_KEY = "" || ELEVENLABS_API_KEY = "TUTAJ_TWOJ_KLUCZ")
        problems.Push("ELEVENLABS_API_KEY: brak klucza API.`n"
            . "   → Klucz wygenerujesz na elevenlabs.io → Profile → API Keys")
    if (WEBHOOK_URL = "" || InStr(WEBHOOK_URL, "TWOJ_WEBHOOK") || !RegExMatch(WEBHOOK_URL, "i)^https?://"))
        problems.Push("WEBHOOK_URL: brak lub nieprawidłowy adres („" WEBHOOK_URL "”).`n"
            . "   → Wklej adres webhooka z Make (Custom webhook) lub n8n (Webhook node, Production URL)")

    gDepsOk := (problems.Length = 0)
    if gDepsOk {
        if showOkTip
            TrayTip("Skrót: " REC_HOTKEY, "ScribeHook gotowy", "Iconi")
        return true
    }

    text := "Znaleziono " problems.Length " problem(y). Popraw wszystkie poniższe punkty "
          . "w sekcji KONFIGURACJA skryptu (lub zainstaluj brakujące programy), "
          . "a następnie uruchom skrypt ponownie (menu w trayu → Reload Script).`n"
    for i, p in problems
        text .= "`n" i ". " p "`n"
    MsgBox(text, "ScribeHook – brakujące elementy", 0x30 | 0x40000)
    return false
}

; Pełna ścieżka do programu (ścieżka bezwzględna lub wyszukiwanie w PATH), "" gdy brak.
ResolveExe(nameOrPath) {
    if (nameOrPath = "")
        return ""
    if RegExMatch(nameOrPath, "[\\/:]")
        return (FileExist(nameOrPath) && !InStr(FileExist(nameOrPath), "D")) ? nameOrPath : ""
    buf := Buffer(32768 * 2)
    n := DllCall("SearchPathW", "Ptr", 0, "Str", nameOrPath, "Str", ".exe"
        , "UInt", 32768, "Ptr", buf, "Ptr", 0, "UInt")
    return n ? StrGet(buf) : ""
}

; Uruchamia komendę w ukrytej konsoli i zwraca stdout+stderr (UTF-8).
CaptureOutput(cmdLine) {
    tmp := A_Temp "\scribehook_" A_TickCount ".txt"
    try RunWait(A_ComSpec ' /c "' cmdLine ' > "' tmp '" 2>&1"', , "Hide")
    out := ""
    try out := FileRead(tmp, "UTF-8")
    try FileDelete(tmp)
    return out
}

ListDshowAudioDevices(ffmpeg) {
    out := CaptureOutput('"' ffmpeg '" -hide_banner -list_devices true -f dshow -i dummy')
    devs := []
    ; nowe ffmpeg: [dshow @ ...] "Nazwa" (audio)
    ; starsze:     sekcja "DirectShow audio devices", potem linie z "Nazwa"
    inAudio := false
    Loop Parse out, "`n", "`r" {
        line := A_LoopField
        if InStr(line, "DirectShow audio devices") {
            inAudio := true
            continue
        }
        if InStr(line, "DirectShow video devices") {
            inAudio := false
            continue
        }
        if InStr(line, "Alternative name")
            continue
        if RegExMatch(line, '"([^"]+)"\s*\(audio\)', &m) || (inAudio && RegExMatch(line, '\]\s+"([^"]+)"', &m))
            if !HasValue(devs, m[1])
                devs.Push(m[1])
    }
    return devs
}

HasValue(arr, val) {
    for v in arr
        if (v = val)
            return true
    return false
}

OnScriptExit(*) {
    if (gPid && ProcessExist(gPid))
        StopFfmpeg(gPid)
    return 0
}

; =============================================================================
;  MINIMALNY PARSER JSON (UTF-16 w AHK, pełna obsługa \uXXXX i par surogatów)
; =============================================================================
class Json {
    static Parse(src) {
        len := StrLen(src)
        pos := 1
        if (len && Ord(SubStr(src, 1, 1)) = 0xFEFF)   ; BOM
            pos := 2
        val := Json._Value(src, &pos, len)
        Json._Ws(src, &pos, len)
        if (pos <= len)
            throw Error("nadmiarowe dane na pozycji " pos)
        return val
    }

    static _Ws(s, &p, len) {
        while (p <= len && InStr(" `t`r`n", SubStr(s, p, 1)))
            p++
    }

    static _Value(s, &p, len) {
        Json._Ws(s, &p, len)
        if (p > len)
            throw Error("nieoczekiwany koniec danych")
        ch := SubStr(s, p, 1)
        if (ch = "{")
            return Json._Object(s, &p, len)
        if (ch = "[")
            return Json._Array(s, &p, len)
        if (ch = '"')
            return Json._String(s, &p, len)
        if (SubStr(s, p, 4) == "true") {
            p += 4
            return true
        }
        if (SubStr(s, p, 5) == "false") {
            p += 5
            return false
        }
        if (SubStr(s, p, 4) == "null") {
            p += 4
            return ""
        }
        if RegExMatch(s, "A)-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?", &m, p) {
            p += m.Len
            return Number(m[0])
        }
        throw Error("nieoczekiwany znak '" ch "' na pozycji " p)
    }

    static _Object(s, &p, len) {
        obj := Map()
        p++
        Json._Ws(s, &p, len)
        if (SubStr(s, p, 1) = "}") {
            p++
            return obj
        }
        Loop {
            Json._Ws(s, &p, len)
            if (SubStr(s, p, 1) != '"')
                throw Error("oczekiwano klucza na pozycji " p)
            key := Json._String(s, &p, len)
            Json._Ws(s, &p, len)
            if (SubStr(s, p, 1) != ":")
                throw Error("oczekiwano ':' na pozycji " p)
            p++
            obj[key] := Json._Value(s, &p, len)
            Json._Ws(s, &p, len)
            ch := SubStr(s, p, 1)
            p++
            if (ch = ",")
                continue
            if (ch = "}")
                return obj
            throw Error("oczekiwano ',' lub '}' na pozycji " (p - 1))
        }
    }

    static _Array(s, &p, len) {
        arr := []
        p++
        Json._Ws(s, &p, len)
        if (SubStr(s, p, 1) = "]") {
            p++
            return arr
        }
        Loop {
            arr.Push(Json._Value(s, &p, len))
            Json._Ws(s, &p, len)
            ch := SubStr(s, p, 1)
            p++
            if (ch = ",")
                continue
            if (ch = "]")
                return arr
            throw Error("oczekiwano ',' lub ']' na pozycji " (p - 1))
        }
    }

    static _String(s, &p, len) {
        p++                                     ; otwierający cudzysłów
        out := ""
        Loop {
            if (p > len)
                throw Error("niezakończony string")
            if RegExMatch(s, 'A)[^"\\]+', &m, p) {
                out .= m[0]
                p += m.Len
                continue
            }
            if (SubStr(s, p, 1) = '"') {
                p++
                return out
            }
            esc := SubStr(s, p + 1, 1)          ; znak po backslashu
            p += 2
            switch esc, true {
                case '"': out .= '"'
                case "\": out .= "\"
                case "/": out .= "/"
                case "b": out .= "`b"
                case "f": out .= "`f"
                case "n": out .= "`n"
                case "r": out .= "`r"
                case "t": out .= "`t"
                case "u":
                    code := Json._Hex4(s, p)
                    p += 4
                    if (code >= 0xD800 && code <= 0xDBFF && SubStr(s, p, 2) == "\u") {
                        low := Json._Hex4(s, p + 2)
                        if (low >= 0xDC00 && low <= 0xDFFF) {
                            code := 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00)
                            p += 6
                        }
                    }
                    out .= Chr(code)
                default:
                    throw Error("nieprawidłowa sekwencja ucieczki na pozycji " (p - 2))
            }
        }
    }

    static _Hex4(s, p) {
        h := SubStr(s, p, 4)
        if !RegExMatch(h, "^[0-9A-Fa-f]{4}$")
            throw Error("nieprawidłowe \u na pozycji " p)
        return Integer("0x" h)
    }
}
