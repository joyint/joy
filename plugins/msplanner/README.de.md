Hält die Items eines Joy-Projekts und die Aufgaben eines Planner-Plans gleich, in beide Richtungen. Synchronisiert wird nur, was Joy kennt; alles andere in Planner bleibt, wie es ist.

**Noch nicht fertig:** Die Anmeldung bei Microsoft ist in dieser Version nicht möglich, deshalb kann nichts synchronisiert werden.

## Erste Schritte

1. Ein Projektmanager fügt das Plugin zum Projekt hinzu: `joy plugins enable msplanner`.
2. Melde dich mit deinem Microsoft-Geschäftskonto an: `joy msplanner login`. Die Anmeldung gilt nur für dieses Projekt.
3. Ein Projektmanager wählt den Plan: `joy msplanner config set plan <ID>`. Bei einer ID, die du nicht siehst, nennt die Antwort deine Pläne.
4. `joy msplanner sync` synchronisiert sofort. Solange das Projekt in der App geöffnet ist, geschieht es von selbst.

Alle, die synchronisieren wollen, installieren das Plugin und melden sich an. Mehrere Personen können gleichzeitig synchronisieren.

## Befehle

| Befehl | Was er tut |
|--------|------------|
| `login` | Zeigt einen Code, den du auf einer Seite von Microsoft eingibst, und wartet auf dich |
| `logout` | Entfernt die Microsoft-Anmeldung dieses Projekts |
| `status` | Wer angemeldet ist, welcher Plan benutzt wird, wann zuletzt synchronisiert wurde und was im Weg steht |
| `sync` | Synchronisiert sofort |

## Einstellungen

| Einstellung | Bedeutung | Art |
|-------------|-----------|-----|
| `plan` | Der Plan, mit dem das Projekt synchronisiert wird, für alle gleich | Projekt |
| `interval` | Minuten zwischen zwei Abfragen bei Planner, 5 ohne eigenen Wert | Projekt, eigener Wert |

Eine Änderung in Joy geht sofort an Planner. Planner meldet Änderungen nicht, deshalb wird im eingestellten Abstand danach gefragt.

## Status

| Joy | an Planner | Planner | zurück an Joy |
|-----|------------|---------|---------------|
| new, open | Nicht begonnen | Nicht begonnen | das Item bleibt, wie es ist; war es schon weiter, ist es wieder open |
| in-progress, review | In Bearbeitung | In Bearbeitung | in-progress |
| closed | Abgeschlossen | Abgeschlossen | closed |
| deferred | Abgeschlossen | | |

## Priorität

| Joy | an Planner | Planner | zurück an Joy |
|-----|------------|---------|---------------|
| low | Niedrig | Niedrig | low |
| medium | Mittel | Mittel | medium |
| high | Wichtig | Wichtig | high |
| critical, extreme | Dringend | Dringend | critical; ein Item mit extreme bleibt extreme |

## Andere Felder

| Feld | an Planner | zurück an Joy |
|------|------------|---------------|
| Titel, Beschreibung | ja | ja |
| Milestone | der Bucket mit dem Titel des Milestones, `No milestone` für Items ohne Milestone | ja; ein Bucket mit anderem Namen sagt nichts über den Milestone, und die Aufgabe darf darin bleiben |
| zugewiesene Personen | ja, gefunden über ihre E-Mail-Adresse | ja; wer kein Mitglied ist, bleibt nur in Planner zugewiesen |
| ID, Typ, Abhängigkeiten | unter der Beschreibung, zur Information | nein |

Verschlüsselte Items werden nie synchronisiert. Wird ein Item verschlüsselt, nachdem es synchronisiert wurde, entfernt das Plugin Titel und Beschreibung aus den gemeinsamen Daten des Projekts und lässt die Aufgabe in Ruhe: **Der frühere Text steht weiter in Planner** und in der Historie des Git-Repositorys. `joy msplanner status` sagt, wie viele Items das betrifft. Lösche die Aufgabe in Planner, wenn der Text dort nicht bleiben darf. Wird das Item entschlüsselt, geht die Synchronisierung weiter, und Titel und Beschreibung aus Joy ersetzen die in Planner.

## Neu und gelöscht

- Jedes offene Item bekommt eine Aufgabe. Geschlossene und zurückgestellte Items bekommen keine, aber eine vorhandene Aufgabe wird aktuell gehalten.
- Aus einer Aufgabe, die in Planner entsteht, wird ein Item vom Typ Task. Das Plugin markiert die Aufgabe zuerst, damit von mehreren Personen nur eine das Item anlegt. Wird das unterbrochen, kann nach zehn Minuten jemand anderes übernehmen.
- Eine in Planner gelöschte Aufgabe löscht kein Item. Sie kommt zurück, wenn sich das Item ändert.
- Ein in Joy gelöschtes Item löscht keine Aufgabe.
- Synchronisieren zwei Computer ein neues Item fast im selben Moment, können zwei Aufgaben dafür entstehen. Die Synchronisierung sagt es, und du löschst eine davon.

## Wenn sich beide Seiten geändert haben

Joy führt Feld für Feld zusammen. Wurde dasselbe Feld auf beiden Seiten geändert, gilt die spätere Änderung. Planner sagt nicht, wann eine Aufgabe geändert wurde, deshalb gelten seine Änderungen als gerade eben gemacht.

Was das Projekt dem Plugin nicht erlaubt, zum Beispiel ein Item ohne die nötige Capability zu schließen, unterbleibt, und Planner wird auf den Stand des Projekts zurückgesetzt.

## Große Projekte

Eine große Synchronisierung läuft in Teilen. Jede Aufgabe wird gespeichert, sobald sie fertig ist, und der nächste Aufruf macht dahinter weiter. Bittet Microsoft zu warten, wartet das Plugin.

## Ausschalten

`joy plugins disable msplanner` nimmt das Plugin aus dem Projekt. In Planner wird nichts gelöscht, und es gibt keine letzte Synchronisierung.

## Berechtigungen bei Microsoft

`Tasks.ReadWrite` für die Pläne und Aufgaben, `User.Read` für dein eigenes Konto, `User.ReadBasic.All`, um Mitglieder über ihre E-Mail-Adresse zu finden, und `offline_access`, damit du dich nicht jede Stunde anmelden musst. Nur Basic-Pläne lassen sich synchronisieren; Premium-Pläne bietet Microsoft anderen Programmen nicht an.
