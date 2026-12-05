# still. 0.0.12

Ein persönlicher YouTube-Radioplayer für Windows x64. Die Oberfläche wird mit GPUI 0.2.2 direkt in Rust gezeichnet. libmpv lädt Audio und Video gemeinsam; SQLite speichert Kanäle, Playlists und persönliche Einstellungen. Für die Oberfläche werden weder ein Browser noch WebView2 benötigt.

## Starten und bestehende Daten übernehmen

Das vollständige Release in einen beschreibbaren Ordner entpacken und `still-radio.exe` starten. Der mitgelieferte Ordner `lib` mit `libmpv-2.dll`, `yt-dlp.exe` und `deno.exe` muss neben der EXE bleiben. Deno unterstützt die YouTube-Auflösung durch yt-dlp. Eine separate Installation von Python, ffmpeg oder WebView2 ist nicht erforderlich. Das Paket enthält ausschließlich die EXE und diese drei Laufzeitdateien, keine Anleitung, Prüfberichte, Release-Infos oder Hashdateien.

Die Windows-x64-Ausgabe findest du unter [GitHub Releases](https://github.com/jg3rme1ster/still./releases/latest). Die App verwendet standardmäßig `data` neben der EXE. Mit `STILL_DATA_DIR` kannst du einen anderen Datenordner wählen.

Der Quellcode von still. steht unter der [Apache-Lizenz 2.0](LICENSE).

### Updates

Ab 0.0.12 prüft still. beim Start und anschließend täglich die stabilen GitHub Releases. Unter **Optionen** kannst du die Prüfung jederzeit wiederholen. **Installieren & neu starten** lädt das vollständige Paket, vergleicht seine SHA-256-Prüfsumme mit GitHub und prüft die vier Programmdateien. Erst dann speichert still. die Wiedergabeposition und startet neu. Die Installation verwendet Windows PowerShell und benötigt Schreibzugriff auf den Programmordner. Bibliothek, API-Schlüssel und Playlists bleiben in deinem Datenordner.

Für den ersten Wechsel von 0.0.11 die laufende App über das Tray beenden und `still-radio.exe` sowie `lib` aus dem entpackten Release in den vorhandenen Programmordner kopieren. So ist der Updater beim nächsten Start verfügbar.

Für eine neue Veröffentlichung den Quellstand mit `v<Version>` taggen und das getestete `release.zip` als Asset eines stabilen GitHub Releases hochladen. Im ZIP liegen die EXE und der Ordner `lib` unter `LoFi-Radioplayer_<Version>/`. Die Versionsnummer im Tag, im Ordnernamen und in der EXE muss übereinstimmen. Das als **Latest** veröffentlichte Release wird den Playern angeboten.

Bestehende Bibliotheken bleiben lesbar. Ein älteres `webview`-Profil wird von der nativen Oberfläche nicht benötigt; es wird beim Start nicht eigenmächtig gelöscht. Bei einer neuen Bibliothek ist die Videoanzeige zunächst ausgeblendet. Bereits gespeicherte Einstellungen werden übernommen.

## Fenster, Tray und Wiedergabe

Die kompakte Ansicht bietet vier untere Tabs: **Player**, **Bibliothek**, **Playlists** und **Optionen**. Über den Umschalter ist die Vollansicht erreichbar. Die native Fensterleiste entfällt; die freie Fläche im App-Kopf dient zum Verschieben. Die vorgesehenen Inhaltsgrößen sind 430 × 820 beziehungsweise 1180 × 820; sie werden auf den verfügbaren Monitorarbeitsbereich begrenzt. Listen scrollen innerhalb der Oberfläche.

Hover über dem Tray-Symbol öffnet eine kompakte Vorschau ohne Fokuswechsel. Ein Klick hält sie offen, ein weiterer blendet sie aus. Beim Wechsel von der Vollansicht in den Kompaktmodus erscheint das Fenster wieder mittig über dem Tray-Symbol. Am Monitorrand bleibt es vollständig im Arbeitsbereich. Bei verborgenem Symbol orientiert es sich am Infobereich. Das Tray-Menü bietet beide Ansichten, Wiedergabe/Pause, vorherigen und nächsten Titel sowie **Beenden**. Der Tray-Button im App-Kopf blendet das Fenster aus; auch ein Schließbefehl wie Alt+F4 verbirgt die App im Infobereich. Ein zweiter Start mit demselben Datenordner aktiviert die bestehende Instanz.

Das Tray-Kontextmenü folgt unabhängig vom App-Design dem Windows-Hell-/Dunkelmodus. Windows zeichnet das Menü vollständig selbst; Schrift, Abstände, Rundungen und Bedienung bleiben unverändert. Ein lokaler Adapter aktiviert lediglich die native Theme-Unterstützung für diesen Prozess und das Tray-Fenster. Hoher Kontrast bleibt berücksichtigt; fehlen die erforderlichen Windows-Funktionen, bleibt die normale Systemdarstellung erhalten. Es wird keine systemweite Design-Einstellung verändert.

Audio läuft unabhängig von der gewählten Seite und dem sichtbaren Fenster. Im kompakten Player steht die Warteschlange unter dem aktuellen Titel. In der Vollansicht steht sie auf der Playerseite neben dem Wiedergabebereich. Die Liste lässt sich scrollen. Ein Klick spielt den gewählten Eintrag. Ohne Zufallswiedergabe steht der nächste Titel oben. Weiteres Stöbern in der Bibliothek behält die gestartete Auswahl bei. Die Wiedergabesteuerung bleibt am unteren Rand erreichbar. Auf anderen kompakten Seiten ist ein Mini-Player verfügbar.

Video wird immer mitgeladen. Beim Ein- und Ausblenden bleiben Wiedergabeposition und Pausenstatus erhalten. In der Schallplattenansicht dreht sich die Platte mit dem Label „still.“, unten rechts bewegen sich die Equalizer-Balken. Beide Animationen teilen sich einen Takt von höchstens 24 Bildern pro Sekunde. Bei Pause, ausgeblendetem Fenster oder deaktivierten Windows-Animationen ruhen sie.

Bewege die Maus über das Video oder die Schallplatte, um die runden **15-Sekunden-Pfeile** einzublenden. Links neben der Platte springst du zurück, rechts daneben vor. Auch im Videobild sitzen die Pfeile an den Seiten. Das funktioniert ebenso bei Pause. Bei Livestreams bleiben die Pfeile verborgen und der Fortschrittsbalken ist grau. Der Player erkennt den Livestatus auch bei direkt geöffneten Links. Ein Klick neben einen Bearbeitungsdialog schließt ihn.

Das Teilen-Symbol links neben der Kamera öffnet den aktuellen Titel auf YouTube im Standardbrowser. Unter **Bibliothek → Einzelvideos → +** kannst du einen Videolink mit **Abspielen** direkt starten oder mit **Speichern** zur Bibliothek hinzufügen. Private, gelöschte, regional oder durch Anmeldung eingeschränkte Inhalte können die Wiedergabe verhindern. Dafür zeigt der Player eine Fehlermeldung an.

## Bibliothek, Kanäle und Radio

Kanäle, Kanaltitel, Einzelvideos und Radiosender lassen sich durchgehend scrollen. Beim Zurückkehren öffnet die Bibliothek die letzte Ansicht. Jede Liste und jeder Kanal merkt sich Suchtext, Sichtbarkeit entfernter Titel und Scrollposition, auch nach einem Neustart. Die Suchleiste bleibt oben stehen. Im geöffneten Kanal findet sie Teilbegriffe im Videotitel. Mit **×** rechts im Feld leerst du die Suche. In der Kanalübersicht findet sie auch Kanäle anhand eines enthaltenen Titels. Im Drei-Punkte-Menü öffnet **Auf YouTube öffnen** den jeweiligen Kanal oder Titel im Standardbrowser.

Neue Bibliotheken beginnen mit den 22 Kanalquellen aus `kanaele-und-kategorien.json`. Es werden keine Demovideos oder automatischen Playlists angelegt. Der gemischte Kanal `@claude` ist zunächst vom gemeinsamen Abgleich ausgenommen; `@loficlaude` ist eine separate Quelle. Kategorien sind aus der Oberfläche entfernt; ältere Zuordnungen bleiben ausschließlich für die Kompatibilität vorhandener Daten und Playlistdateien erhalten.

Die Bibliothek zeigt nur Kanäle mit verfügbaren Titeln. Entfernte, gesperrte und erst geplante Titel zählen nicht mit. Beim Überfahren leuchtet die ganze Kanal- oder Titelzeile auf. Ein Klick öffnet den Kanal oder spielt den Titel ab. Stern und Drei-Punkte-Menü lassen sich unabhängig davon bedienen. Unter **Optionen → Kanäle verwalten** bleiben alle Quellen erreichbar, auch noch leere Kanäle. Dort können sie hinzugefügt, einzeln indexiert oder entfernt werden. Ihre Aktivierung steuert die Teilnahme am Gesamtabgleich; bereits indexierte Titel bleiben bei deaktivierter Indexierung verfügbar.

Ein Klick auf den Stern markiert einen Kanal als Favoriten. Markierte Kanäle stehen oben, innerhalb beider Gruppen gilt die alphabetische Reihenfolge. Im geöffneten Kanal schaltet ein einziger Button durch **↓ Neueste zuerst**, **↑ Älteste zuerst**, **↑ A–Z** und **↓ Z–A**. Die App merkt sich die Auswahl. Beide Zeitsortierungen verwenden das Veröffentlichungsdatum auf YouTube. Titel ohne bekanntes Datum stehen jeweils am Ende. Das Aktualisieren-Symbol neben dem Stern gleicht den geöffneten Kanal ab. Beim schlüssellosen Abgleich verwendet still. die von YouTube gelieferten ungefähren Veröffentlichungszeiten und bei Gleichstand die Position in der Kanalliste.

Unter **Bibliothek → Einzelvideos → +** speicherst du einen YouTube-Videolink. Die laufende Wiedergabe läuft weiter. Unterschiedliche Links zum selben Video ergeben einen Eintrag. Einzeln gespeicherte Videos bleiben auch nach dem Entfernen ihres Kanals erhalten. Vorhandene Kanaldaten erscheinen sofort. Bei neuen Links ergänzt yt-dlp Titel, Dauer und Livestatus im Hintergrund. Ist YouTube nicht erreichbar, bleibt der Link unter seiner Video-ID gespeichert. Ein erneutes Hinzufügen oder der nächste App-Start stößt den Abruf erneut an.

Buttons sind rahmenlos. **+** steht für Hinzufügen, das kreisförmige Pfeilsymbol für Indexieren und die rote Mülltonne für Entfernen. Die Kanalverwaltung bündelt zusätzliche Aktionen in einem eigenen Dialog.

**Bibliothek → Radio** enthält die beim letzten Abgleich als laufend erkannten Streams. Ein Sender hat dieselbe Zeile wie ein Video. Ein Klick auf die Senderzeile startet den Stream. Ein weiterer Klick pausiert ihn oder setzt ihn fort. Der Livestatus wird beim Indexieren aktualisiert.

Ein ausgefülltes Herz kennzeichnet einen favorisierten Titel. Einzelne Titel lassen sich einer Playlist hinzufügen, entfernen und wiederherstellen. Die Auswahl bleibt über erneute Indexierung und Cacheablauf hinweg gespeichert.

## Eigene Playlists

Manuelle Playlists enthalten gezielt ausgewählte Titel in eigener Reihenfolge. Ein Titel kann in mehreren Listen stehen. Das Entfernen eines Playlist-Eintrags oder einer ganzen Playlist löscht keine anderen Bibliothekstitel.

**Favoriten** ist eine automatisch gepflegte Standardplaylist. Sie erscheint nur, solange mindestens ein verfügbarer Titel favorisiert ist, und verschwindet nach Entfernen des letzten Favoriten aus der Übersicht. Favoriten werden über das Herz am Titel oder Player verwaltet; die Standardplaylist braucht keine eigene Datenbankliste.

Neu angelegte Playlists sind manuell. Bereits vorhandene oder importierte Smart-Playlists bleiben kompatibel und behalten beim Umbenennen ihre bisherigen Regeln. Es gibt keine neue Kategorie- oder Regelauswahl in der Oberfläche. Beim Öffnen älterer Bibliotheken entfernt die bestehende einmalige Migration ausschließlich erkennbar unveränderte, früher automatisch erzeugte Kategorien-Playlists; eigene und bearbeitete Listen bleiben erhalten.

## Playlists importieren und exportieren

Im Playlistbereich stehen **Importieren** und **Exportieren** zur Verfügung. Die Übersicht exportiert alle Playlists als JSON; eine einzelne Playlist kann auch als M3U8 gespeichert werden.

| Format | Enthaltene Informationen |
|---|---|
| `.json` | Eine oder mehrere Playlists mit Namen, Typ, manueller Reihenfolge, Kategorie-Regel, Ausschlüssen und Titelsnapshot. |
| `.m3u8` / `.m3u` | Eine flache Playlist mit Namen, Titeln, Dauer und öffentlichen YouTube-Links. Smart-Regeln und Kategoriezuordnungen werden nicht übertragen. |

Das JSON-Format trägt `"format": "still-playlists"` und `"version": 1`. Kategorien werden anhand ihrer Namen übertragen. Titel enthalten ausschließlich stabile YouTube-Video-IDs und beschreibende Angaben; API-Schlüssel, Cookies, temporäre Streamadressen, persönliche Hörpositionen und lokale Dateipfade werden nicht exportiert.

Importe sind additiv: Sie legen neue Playlists an und überschreiben keine bestehenden Listen. Wiederholtes Importieren derselben Datei erzeugt daher weitere Listen. Alle Einträge einer Datei werden gemeinsam gespeichert; bei einem Fehler wird der Import vollständig zurückgerollt. Bereits vorhandene persönliche Entfernen- oder Sperrentscheidungen bleiben erhalten.

Importierte Titel sind sofort in ihrer Playlist sichtbar und können ohne vorherige Kanalindexierung abgespielt werden. Favorisierte Importtitel erscheinen auch in Favoriten. Fehlende Titelangaben werden als `YouTube · <Video-ID>` dargestellt. Es werden keine künstlichen Kanäle angelegt. Falls der Kanal später indexiert wird, haben dessen aktuelle Metadaten Vorrang vor dem importierten Snapshot. Die importierte Identität bleibt über Cacheablauf und Entfernen eines Kanalabonnements hinweg erhalten.

Dateien müssen UTF-8 verwenden und dürfen höchstens 8 MiB groß sein. JSON erlaubt bis zu 100 Playlists und insgesamt 20.000 Titel- beziehungsweise Ausschlusseinträge. Ungültige IDs, unbekannte JSON-Felder, nicht unterstützte Formatversionen sowie beliebige Streaming- oder lokale Dateiadressen werden abgelehnt. Für M3U8 werden öffentliche HTTPS-YouTube-Links oder Video-IDs akzeptiert; doppelte Titel-IDs werden unter Beibehaltung ihres ersten Auftretens zusammengeführt. Ein M3U8-Import ist immer eine manuelle Playlist.

## Indexierung ohne Schlüssel und optionale API

Standard ist yt-dlp 2026.10.26. Für die öffentlichen Kanalrubriken sind weder ein API-Schlüssel noch Browser-Cookies oder eine Anmeldung vorgesehen. Die Indexierung liest ausschließlich Metadaten, keine dauerhaften Audio- oder Videodateien. Wiedergabe puffert Medien getrennt davon über libmpv.

Die normale Grenze ist 200 Einträge je Rubrik; 50, 1.000 oder alle sind einstellbar. Erfasst werden **Videos** und bei aktivierter Option zusätzlich **Streams**. Shorts werden nicht separat indexiert. Der vollständige Abgleich hebt die Grenze auf. Beide Methoden vergleichen die YouTube-IDs mit dem gespeicherten Kanalbestand und zählen nur neue Titel. Bekannte Titel überspringt still. auch dann, wenn sie vor neuen Uploads stehen. Persönlich entfernte Titel bleiben ausgeblendet. Laufende und angekündigte Streams, fehlende Uploaddaten sowie bald ablaufende Metadaten werden bei Bedarf aktualisiert. Abbrechen beendet den laufenden Helfer, bereits gespeicherte Titel bleiben erhalten. Das Ausblenden ins Tray unterbricht einen Abgleich nicht.

Optional kann in **Optionen** die YouTube Data API gewählt werden. Dafür einen eigenen YouTube-Data-API-v3-Schlüssel hinterlegen. Er wird mit Windows-DPAPI geschützt und kann nur vom zugehörigen Windows-Benutzer entschlüsselt werden. Der Schlüssel bleibt vom Playlist-Export ausgeschlossen. Ein gespeicherter Schlüssel wird nur im ausdrücklich gewählten API-Modus verwendet.

Im API-Modus gilt die Upload-Grenze je Kanal. Laufende Streams werden zusätzlich gesucht, da sie nicht zuverlässig in der Upload-Liste stehen; die zusätzliche Suche beansprucht API-Kontingent. Fehler der Livestreamsuche verhindern den gewöhnlichen Upload-Abgleich nicht. Kategorien, Favoriten, Reihenfolgen und persönliche Titelentfernungen bleiben bei einem Abgleich erhalten.

## Datenhaltung

YouTube-Kanalmetadaten laufen nach 30 Tagen ab und werden bei erneuter Indexierung aufgefrischt. Eigene Kategorien, Favoriten, Hörpositionen, Playlist-Verweise und importierte Titel werden getrennt gespeichert. Fehlende Kanalmetadaten können durch einen erneuten Abgleich wiederhergestellt werden. Unbekannte Titel-IDs bleiben beim JSON-Export manueller Playlists erhalten.

Das Entfernen eines Kanals bereinigt dessen indexierte Metadaten und zuordenbare Playlist-Verweise. Ausdrücklich importierte Titel bleiben unabhängige Bibliothekseinträge. Persönliche Video-Vorlieben werden für ein späteres Wiederhinzufügen aufbewahrt. Alte Kategoriezuordnungen werden nicht gelöscht oder beim bloßen Umbenennen einer Playlist verändert.

## Bauen und prüfen

Der Windows-Build verwendet Rust für `x86_64-pc-windows-gnu`, MinGW-w64 mit `gcc` und `windres` sowie den Shadercompiler `fxc.exe` aus dem Windows SDK. Lege die GNU-Werkzeuge in den `PATH` und setze `GPUI_FXC_PATH` auf den vollständigen Pfad zu `fxc.exe`. Ein kurzer Quellpfad ohne Sonderzeichen erleichtert den Build mit MinGW.

Im Verzeichnis mit `Cargo.toml` ausführen.

```powershell
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo test --locked --lib --no-default-features
cargo build --locked --release --target x86_64-pc-windows-gnu
```

Die fertige `still-radio.exe` liegt unter `target/x86_64-pc-windows-gnu/release`. Kopiere zum Start den Ordner `lib` aus dem Windows-Release daneben. Für Entwicklungsstarts können `STILL_YT_DLP`, `STILL_MPV` und `STILL_DENO` auf die absoluten Pfade der jeweiligen Dateien zeigen.

Das Windows-Paket dieser Version enthält yt-dlp `2026.10.26`, Deno `2.9.8` und libmpv aus dem Build `20261111` (mpv `bcde6b93c`). Quellcode und Lizenzhinweise der Laufzeitkomponenten stehen bei den jeweiligen Projekten. [yt-dlp](https://github.com/yt-dlp/yt-dlp/tree/2026.10.26) · [Deno](https://github.com/denoland/deno/tree/v2.9.8) · [mpv](https://github.com/mpv-player/mpv/tree/bcde6b93c)

## Quellstruktur

- `src/native_ui.rs`, `src/native_input.rs`: GPUI-Oberfläche und native Eingaben.
- `src/desktop.rs`, `src/tray_hover.rs`, `src/native_tray_menu.rs`: Windows-Fenster, Tray, Systemfarben des Kontextmenüs, Hoverzustände und Instanzaktivierung.
- `src/player.rs`: libmpv-Worker und Wiedergabezustand.
- `src/app.rs`: UI-unabhängiger Dienst mit Hintergrundindexierung und Änderungsrevision.
- `src/store.rs`, `src/model.rs`: SQLite, Migrationen und Bibliotheksmodell.
- `src/domain.rs`, `src/playlist_io.rs`: Filter/Warteschlange und portabler Playlist-Austausch.
- `src/yt_dlp.rs`, `src/youtube.rs`, `src/secret.rs`: Metadatenhelfer, optionale API und Windows-DPAPI.
- `kanaele-und-kategorien.json` enthält die mitgelieferten Kanalquellen.
- `src/updates.rs` und `src/update.ps1` prüfen GitHub Releases und installieren das portable Windows-Paket.

Die Umstellung ersetzt WebView und iframe. Daraus wird keine feste RAM-, CPU- oder Startzeitersparnis abgeleitet; solche Werte müssen am tatsächlich gebauten Programm gemessen werden.

Unter Windows verwendet GPUI seinen vorhandenen DXGI-Modus (`GPUI_DISABLE_DIRECT_COMPOSITION=1`, nur im App-Prozess gesetzt). Der Standardmodus von GPUI 0.2.2 legt seine DirectComposition-Fläche vor native Kindfenster; der DXGI-Modus lässt die libmpv-Videofläche sichtbar. Hintergrund: [Microsofts Dokumentation zu CreateTargetForHwnd](https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-idcompositiondevice-createtargetforhwnd). Die GPUI-Abhängigkeit selbst bleibt unverändert.
